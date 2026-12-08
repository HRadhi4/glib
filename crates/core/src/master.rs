//! Voice-over finishing chain, as a studio engineer would set it up for narration:
//! rumble filter -> (noise removal, in engines) -> tone shaping -> de-esser -> compressor
//! -> loudness to a LUFS target (ITU-R BS.1770 / EBU R128) -> true-peak limiter.

use crate::dsp::{self, Biquad, Kind};
use serde_json::{json, Value};

// ------------------------------------------------------------------ loudness
/// BS.1770 K-weighting (pre-filter shelf + RLB high-pass), designed for any sample rate the way
/// libebur128 does, which reproduces the standard's published 48 kHz coefficients exactly.
fn k_weight(x: &[f32], sr: u32) -> Vec<f32> {
    let rate = sr as f64;
    let (f0, g, q) = (1681.974450955533f64, 3.999843853973347f64, 0.7071752369554196f64);
    let k = (std::f64::consts::PI * f0 / rate).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad { b: [(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0],
                         a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0] };
    let (f0, q) = (38.13547087602444f64, 0.5003270373238773f64);
    let k = (std::f64::consts::PI * f0 / rate).tan();
    let d = 1.0 + k / q + k * k;
    let hp = Biquad { b: [1.0, -2.0, 1.0], a: [2.0 * (k * k - 1.0) / d, (1.0 - k / q + k * k) / d] };
    dsp::sos(x, &[shelf, hp])
}

/// Integrated loudness (LUFS) with absolute (-70) and relative (-10 LU) gates.
pub fn lufs(x: &[f32], sr: u32) -> f32 {
    let block = (0.4 * sr as f64) as usize;
    let hop = (0.1 * sr as f64) as usize;
    let mut v = x.to_vec();
    if v.len() < block {
        v.resize(block, 0.0);
    }
    let y = k_weight(&v, sr);
    let n = 1 + (y.len() - block) / hop;
    let z: Vec<f64> = (0..n).map(|i| y[i * hop..i * hop + block].iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / block as f64).collect();
    let l = |e: f64| -0.691 + 10.0 * (e + 1e-12).log10();
    let gated: Vec<f64> = z.iter().copied().filter(|&e| l(e) > -70.0).collect();
    if gated.is_empty() {
        return -70.0;
    }
    let rel = l(gated.iter().sum::<f64>() / gated.len() as f64) - 10.0;
    let z2: Vec<f64> = gated.iter().copied().filter(|&e| l(e) > rel).collect();
    let use_ = if z2.is_empty() { &gated } else { &z2 };
    l(use_.iter().sum::<f64>() / use_.len() as f64) as f32
}

pub fn true_peak_db(x: &[f32], sr: u32) -> f32 {
    let up = dsp::resample(x, sr, sr * 4);
    20.0 * (dsp::peak(&up) + 1e-12).log10()
}

// ------------------------------------------------------------------ dynamics helpers
/// RMS level per short block in dB, and the block size in samples.
fn env_db(x: &[f32], sr: u32, ms: f32) -> (Vec<f32>, usize) {
    let h = ((sr as f32 * ms / 1000.0) as usize).max(1);
    let n = x.len() / h;
    if n == 0 {
        return (vec![-120.0], h);
    }
    let v = (0..n)
        .map(|i| {
            let e = x[i * h..(i + 1) * h].iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / h as f64;
            (10.0 * (e + 1e-12).log10()) as f32
        })
        .collect();
    (v, h)
}

/// Attack/release ballistics on a block-rate level (analog-style detector).
fn smooth(level: &[f32], attack_blocks: f32, release_blocks: f32, start: f32) -> Vec<f32> {
    let ka = (-1.0 / attack_blocks.max(1e-3)).exp();
    let kr = (-1.0 / release_blocks.max(1e-3)).exp();
    let mut s = start;
    level
        .iter()
        .map(|&v| {
            let k = if v > s { ka } else { kr };
            s = k * s + (1.0 - k) * v;
            s
        })
        .collect()
}

/// Block-rate gain to per-sample gain (linear interpolation between block centres).
fn to_samples(g: &[f32], h: usize, n: usize) -> Vec<f32> {
    let mut out = vec![0f32; n];
    if g.is_empty() {
        return vec![1.0; n];
    }
    for (i, o) in out.iter_mut().enumerate() {
        let pos = (i as f32 + 0.5) / h as f32 - 0.5;
        if pos <= 0.0 {
            *o = g[0];
        } else if pos >= (g.len() - 1) as f32 {
            *o = g[g.len() - 1];
        } else {
            let k = pos.floor() as usize;
            let f = pos - k as f32;
            *o = g[k] * (1.0 - f) + g[k + 1] * f;
        }
    }
    out
}

/// Typical level of the voice itself (ignores pauses).
pub fn speech_level_db(x: &[f32], sr: u32) -> f32 {
    let (lv, _) = env_db(x, sr, 20.0);
    let top = dsp::percentile(&lv, 95.0);
    let voiced: Vec<f32> = lv.into_iter().filter(|&v| v > top - 30.0).collect();
    if voiced.is_empty() { -60.0 } else { dsp::median(&voiced) }
}

// ------------------------------------------------------------------ stages
pub fn rumble_filter(x: &[f32], sr: u32) -> Vec<f32> {
    dsp::filtfilt(x, &dsp::butter4(Kind::HighPass, 80.0, sr as f64))
}

/// Gentle narration EQ: less boom and box, a touch of presence and air.
pub fn tone(x: &[f32], sr: u32) -> Vec<f32> {
    let f = sr as f64;
    let mut s = vec![
        Biquad::rbj(Kind::LowShelf, 120.0, f, 0.7, -1.5),
        Biquad::rbj(Kind::Peak, 300.0, f, 1.0, -2.0),
        Biquad::rbj(Kind::Peak, 3500.0, f, 0.9, 1.5),
    ];
    if sr > 24000 {
        s.push(Biquad::rbj(Kind::HighShelf, 10000.0, f, 0.7, 1.0));
    }
    dsp::sos(x, &s)
}

/// Split-band de-esser: only the 5-9 kHz band is turned down, only on loud 's' and 'sh'.
pub fn deess(x: &[f32], sr: u32, max_cut_db: f32) -> Vec<f32> {
    let hi = 9000f64.min(sr as f64 / 2.0 - 500.0);
    if hi <= 5500.0 {
        return x.to_vec();
    }
    let mut band_filters = dsp::butter4(Kind::HighPass, 5000.0, sr as f64);
    band_filters.extend(dsp::butter4(Kind::LowPass, hi, sr as f64));
    let band = dsp::filtfilt(x, &band_filters);
    let (b_db, h) = env_db(&band, sr, 2.0);
    let (f_db, _) = env_db(x, sr, 2.0);
    let cut: Vec<f32> = b_db.iter().zip(&f_db).map(|(b, f)| ((b - f + 6.0).max(0.0) * 1.5).min(max_cut_db)).collect();
    let cut = smooth(&cut, 0.5, 15.0, 0.0); // 1 ms attack, 30 ms release
    let g: Vec<f32> = cut.iter().map(|c| dsp::db_to_gain(-c)).collect();
    let g = to_samples(&g, h, x.len());
    x.iter().zip(&band).zip(&g).map(|((&s, &b), &g)| (s - b) + b * g).collect()
}

/// Smooth voice compressor (2:1, threshold just under the speaking level, soft knee).
pub fn compress(x: &[f32], sr: u32) -> Vec<f32> {
    let (ratio, below, knee, attack_ms, release_ms) = (2.0f32, 4.0f32, 6.0f32, 20.0f32, 250.0f32);
    let (lv, h) = env_db(x, sr, 1.0);
    let thr = speech_level_db(x, sr) - below;
    let blk_ms = h as f32 / sr as f32 * 1000.0;
    let det = smooth(&lv, attack_ms / blk_ms, release_ms / blk_ms, -120.0);
    let g: Vec<f32> = det
        .iter()
        .map(|d| {
            let over = d - thr;
            let gr = if over <= -knee / 2.0 {
                0.0
            } else if over >= knee / 2.0 {
                over * (1.0 - 1.0 / ratio)
            } else {
                (1.0 - 1.0 / ratio) * (over + knee / 2.0).powi(2) / (2.0 * knee)
            };
            dsp::db_to_gain(-gr)
        })
        .collect();
    let g = to_samples(&g, h, x.len());
    x.iter().zip(&g).map(|(s, g)| s * g).collect()
}

/// Look-ahead brick-wall limiter on true (4x oversampled) peaks.
pub fn limit(x: &[f32], sr: u32, ceiling_db: f32) -> Vec<f32> {
    if x.is_empty() {
        return vec![];
    }
    let ceiling = dsp::db_to_gain(ceiling_db);
    let h = ((sr as f32 * 0.0005) as usize).max(1); // 0.5 ms blocks
    let n = x.len().div_ceil(h);
    let mut padded = x.to_vec();
    padded.resize(n * h, 0.0);
    let up = dsp::resample(&padded, sr, sr * 4);
    let need: Vec<f32> = (0..n)
        .map(|i| {
            let p = up[(i * 4 * h).min(up.len())..((i + 1) * 4 * h).min(up.len())].iter().fold(0f32, |m, v| m.max(v.abs()));
            (ceiling / (p + 1e-12)).min(1.0)
        })
        .collect();
    let la = 10usize; // 5 ms look-ahead: start reducing before the peak arrives
    let need: Vec<f32> = (0..n).map(|i| need[i.saturating_sub(la)..(i + la + 1).min(n)].iter().fold(1f32, |m, &v| m.min(v))).collect();
    let neg_db: Vec<f32> = need.iter().map(|g| -20.0 * g.log10()).collect();
    let g_db = smooth(&neg_db, 0.01, 60.0 / 0.5, 0.0);
    let g: Vec<f32> = g_db.iter().map(|d| dsp::db_to_gain(-d)).collect();
    let g = to_samples(&g, h, x.len());
    x.iter().zip(&g).map(|(s, g)| (s * g).clamp(-ceiling, ceiling)).collect()
}

pub fn normalise(x: &[f32], sr: u32, target_lufs: f32) -> Vec<f32> {
    let cur = lufs(x, sr);
    if cur <= -69.0 {
        return x.to_vec();
    }
    let g = dsp::db_to_gain(target_lufs - cur);
    x.iter().map(|s| s * g).collect()
}

/// The full chain for one clip (noise removal is done before, by the engines).
pub fn finish(x: &[f32], sr: u32, loudness: f32) -> Vec<f32> {
    if x.len() < sr as usize / 10 {
        return x.to_vec();
    }
    let y = rumble_filter(x, sr);
    let y = tone(&y, sr);
    let y = deess(&y, sr, 8.0);
    let y = compress(&y, sr);
    let y = normalise(&y, sr, loudness);
    limit(&y, sr, -1.0)
}

pub fn report(x: &[f32], sr: u32) -> Value {
    json!({"lufs": (lufs(x, sr) as f64 * 10.0).round() / 10.0, "true_peak": (true_peak_db(x, sr) as f64 * 10.0).round() / 10.0})
}

/// Rough room reverberation time (seconds to fade by 60 dB), from how fast words end.
pub fn echo_seconds(x: &[f32], sr: u32) -> Option<f32> {
    let (lv, _) = env_db(x, sr, 5.0);
    if lv.len() < 200 {
        return None;
    }
    let lv: Vec<f32> = (0..lv.len())
        .map(|i| {
            let s: f32 = (i as isize - 1..=i as isize + 1).map(|j| if j >= 0 && (j as usize) < lv.len() { lv[j as usize] } else { 0.0 }).sum();
            s / 3.0
        })
        .collect();
    let floor = dsp::percentile(&lv, 10.0);
    let mut times = vec![];
    let mut i = 1;
    while i < lv.len() - 100 {
        if lv[i] > floor + 25.0 && lv[i] >= lv[i - 1] && lv[i] >= lv[i + 1] {
            let (peak, mut low) = (lv[i], lv[i]);
            for j in i + 1..(i + 100).min(lv.len()) {
                if lv[j] > low + 3.0 {
                    break;
                }
                low = low.min(lv[j]);
                if lv[j] <= peak - 15.0 {
                    times.push((j - i) as f32 * 0.005);
                    break;
                }
            }
            i += 8;
        } else {
            i += 1;
        }
    }
    if times.len() < 8 { None } else { Some(4.0 * dsp::percentile(&times, 30.0)) }
}

/// Plain-words quality check of a voice recording.
pub fn check_sample(x: &[f32], sr: u32) -> Value {
    let (lv, _) = env_db(x, sr, 20.0);
    if lv.is_empty() || lv.iter().fold(f32::MIN, |m, &v| m.max(v)) < -60.0 {
        return json!({"verdict": "bad", "text": "Almost silent. Check that the right microphone is selected."});
    }
    let floor = dsp::percentile(&lv, 8.0);
    let speech = speech_level_db(x, sr);
    let snr = speech - floor;
    let clipped = x.iter().filter(|v| v.abs() > 0.985).count() as f32 / x.len().max(1) as f32;
    let r1 = |v: f32| (v as f64 * 10.0).round() / 10.0;
    let mut out = json!({"snr": r1(snr), "level": r1(speech)});
    let (verdict, text) = if clipped > 0.0005 {
        ("bad", "Too loud: the recording distorts. Move back a little or lower the microphone level.")
    } else if speech < -42.0 {
        ("warn", "Quite quiet. Move closer to the microphone.")
    } else if snr < 22.0 {
        ("warn", "Noisy room. A quieter room gives a much better voice match.")
    } else if let Some(e) = echo_seconds(x, sr).filter(|&e| e > 0.42) {
        out["echo"] = json!((e * 100.0).round() / 100.0);
        ("warn", "Room echo. Record in a smaller room with soft things around you (curtains, a sofa, clothes in a wardrobe); echo in your samples is copied into the rebuilt voice.")
    } else if snr < 32.0 {
        ("ok", "Good. A little background noise.")
    } else {
        ("good", "Clean recording.")
    };
    out["verdict"] = json!(verdict);
    out["text"] = json!(text);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tone_at(f: f32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(48000.0 * secs) as usize).map(|i| (2.0 * std::f32::consts::PI * f * i as f32 / 48000.0).sin() * amp).collect()
    }
    #[test]
    fn lufs_of_reference_tone() {
        // EBU: a 1 kHz sine at -18 dBFS peak... full-scale 997 Hz sine reads -3.01 LUFS
        let x = tone_at(997.0, 5.0, 1.0);
        let l = lufs(&x, 48000);
        assert!((l - -3.01).abs() < 0.1, "lufs {l}");
    }
    #[test]
    fn finish_hits_target_and_ceiling() {
        let mut x = tone_at(220.0, 4.0, 0.05);
        for (i, v) in x.iter_mut().enumerate() {
            *v *= 0.3 + 0.7 * ((i as f32 / 48000.0 * 3.0).sin().abs());
        }
        let y = finish(&x, 48000, -16.0);
        let l = lufs(&y, 48000);
        assert!((l - -16.0).abs() < 1.0, "lufs {l}");
        assert!(true_peak_db(&y, 48000) <= -0.9);
    }
}
