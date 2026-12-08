//! Signal-processing building blocks: filters, resampling, statistics.

use std::f64::consts::PI;

#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    pub b: [f64; 3],
    pub a: [f64; 2], // a1, a2 (a0 normalised to 1)
}

#[derive(Clone, Copy)]
pub enum Kind {
    Peak,
    LowShelf,
    HighShelf,
    HighPass,
    LowPass,
}

impl Biquad {
    /// RBJ "Audio EQ Cookbook" designs.
    pub fn rbj(kind: Kind, f0: f64, sr: f64, q: f64, gain_db: f64) -> Biquad {
        let a = 10f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * f0 / sr;
        let (cw, sw) = (w0.cos(), w0.sin());
        let alpha = sw / (2.0 * q);
        let (b, den) = match kind {
            Kind::Peak => ([1.0 + alpha * a, -2.0 * cw, 1.0 - alpha * a], [1.0 + alpha / a, -2.0 * cw, 1.0 - alpha / a]),
            Kind::HighShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    [a * ((a + 1.0) + (a - 1.0) * cw + sq), -2.0 * a * ((a - 1.0) + (a + 1.0) * cw), a * ((a + 1.0) + (a - 1.0) * cw - sq)],
                    [(a + 1.0) - (a - 1.0) * cw + sq, 2.0 * ((a - 1.0) - (a + 1.0) * cw), (a + 1.0) - (a - 1.0) * cw - sq],
                )
            }
            Kind::LowShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    [a * ((a + 1.0) - (a - 1.0) * cw + sq), 2.0 * a * ((a - 1.0) - (a + 1.0) * cw), a * ((a + 1.0) - (a - 1.0) * cw - sq)],
                    [(a + 1.0) + (a - 1.0) * cw + sq, -2.0 * ((a - 1.0) + (a + 1.0) * cw), (a + 1.0) + (a - 1.0) * cw - sq],
                )
            }
            Kind::HighPass => ([(1.0 + cw) / 2.0, -(1.0 + cw), (1.0 + cw) / 2.0], [1.0 + alpha, -2.0 * cw, 1.0 - alpha]),
            Kind::LowPass => ([(1.0 - cw) / 2.0, 1.0 - cw, (1.0 - cw) / 2.0], [1.0 + alpha, -2.0 * cw, 1.0 - alpha]),
        };
        Biquad { b: [b[0] / den[0], b[1] / den[0], b[2] / den[0]], a: [den[1] / den[0], den[2] / den[0]] }
    }
}

/// Butterworth of order 4 as two biquads (exact pole Qs).
pub fn butter4(kind: Kind, f0: f64, sr: f64) -> Vec<Biquad> {
    vec![Biquad::rbj(kind, f0, sr, 0.541_196_100_146_197, 0.0), Biquad::rbj(kind, f0, sr, 1.306_562_964_876_376_8, 0.0)]
}

/// Run a cascade of biquads forward (transposed direct form II, f64 state).
pub fn sos(x: &[f32], sections: &[Biquad]) -> Vec<f32> {
    let mut y: Vec<f64> = x.iter().map(|&v| v as f64).collect();
    for s in sections {
        let (mut z1, mut z2) = (0.0f64, 0.0f64);
        for v in y.iter_mut() {
            let inp = *v;
            let out = s.b[0] * inp + z1;
            z1 = s.b[1] * inp - s.a[0] * out + z2;
            z2 = s.b[2] * inp - s.a[1] * out;
            *v = out;
        }
    }
    y.into_iter().map(|v| v as f32).collect()
}

/// Zero-phase filtering (forward then backward), with odd-extension padding at both ends.
pub fn filtfilt(x: &[f32], sections: &[Biquad]) -> Vec<f32> {
    let n = x.len();
    if n < 4 {
        return x.to_vec();
    }
    let pad = (3 * (2 * sections.len() + 1)).max(256).min(n - 1);
    let mut ext = Vec::with_capacity(n + 2 * pad);
    for i in (1..=pad).rev() {
        ext.push(2.0 * x[0] - x[i]);
    }
    ext.extend_from_slice(x);
    for i in 1..=pad {
        ext.push(2.0 * x[n - 1] - x[n - 1 - i]);
    }
    let mut y = sos(&ext, sections);
    y.reverse();
    let mut y = sos(&y, sections);
    y.reverse();
    y[pad..pad + n].to_vec()
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    loop {
        term *= (x / (2.0 * k)) * (x / (2.0 * k));
        sum += term;
        if term < 1e-12 * sum {
            return sum;
        }
        k += 1.0;
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Polyphase resampling with a Kaiser-windowed sinc filter (same design as scipy's resample_poly).
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() {
        return x.to_vec();
    }
    let g = gcd(from as u64, to as u64);
    let (up, down) = ((to as u64 / g) as usize, (from as u64 / g) as usize);
    let maxr = up.max(down);
    let half = 10 * maxr;
    let len = 2 * half + 1;
    let cutoff = 1.0 / maxr as f64;
    let beta = 5.0;
    let i0b = bessel_i0(beta);
    let h: Vec<f64> = (0..len)
        .map(|i| {
            let t = i as f64 - half as f64;
            let sinc = if t == 0.0 { 1.0 } else { (PI * cutoff * t).sin() / (PI * cutoff * t) };
            let r = 2.0 * i as f64 / (len - 1) as f64 - 1.0;
            let w = bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / i0b;
            cutoff * sinc * w * up as f64
        })
        .collect();
    let n_out = (x.len() * up + down - 1) / down;
    let mut y = vec![0f32; n_out];
    for (k, out) in y.iter_mut().enumerate() {
        let t = (k * down + half) as i64; // position in the up-sampled stream, delay-compensated
        let i_hi = (t / up as i64).min(x.len() as i64 - 1);
        let i_lo = ((t - len as i64 + 1) as f64 / up as f64).ceil().max(0.0) as i64;
        let mut acc = 0.0f64;
        let mut i = i_lo;
        while i <= i_hi {
            acc += h[(t - i * up as i64) as usize] * x[i as usize] as f64;
            i += 1;
        }
        *out = acc as f32;
    }
    y
}

/// numpy-style percentile with linear interpolation.
pub fn percentile(v: &[f32], p: f64) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let r = p / 100.0 * (s.len() - 1) as f64;
    let (lo, hi) = (r.floor() as usize, r.ceil() as usize);
    let f = (r - lo as f64) as f32;
    s[lo] + (s[hi] - s[lo]) * f
}

pub fn median(v: &[f32]) -> f32 {
    percentile(v, 50.0)
}

pub fn mean(v: &[f32]) -> f32 {
    if v.is_empty() { 0.0 } else { (v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64) as f32 }
}

pub fn std(v: &[f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let m = mean(v) as f64;
    ((v.iter().map(|&x| (x as f64 - m).powi(2)).sum::<f64>() / v.len() as f64).sqrt()) as f32
}

pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0f32, |m, &v| m.max(v.abs()))
}

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resample_keeps_tone_and_length() {
        let sr = 48000;
        let x: Vec<f32> = (0..sr).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5).collect();
        let y = resample(&x, 48000, 16000);
        assert_eq!(y.len(), 16000);
        let z = resample(&y, 16000, 48000);
        assert_eq!(z.len(), 48000);
        // compare the middle (away from edges)
        let err: f32 = (4000..44000).map(|i| (z[i] - x[i]).abs()).fold(0.0, f32::max);
        assert!(err < 0.01, "round trip error {err}");
        let w = resample(&x, 48000, 44100);
        assert_eq!(w.len(), 44100);
    }
    #[test]
    fn highpass_removes_rumble() {
        let sr = 48000.0;
        let x: Vec<f32> = (0..48000).map(|i| (2.0 * std::f32::consts::PI * 30.0 * i as f32 / 48000.0).sin()).collect();
        let y = filtfilt(&x, &butter4(Kind::HighPass, 80.0, sr));
        assert!(peak(&y[10000..38000]) < 0.08);
    }
}
