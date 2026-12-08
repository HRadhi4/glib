//! Sound files and editing: reading any common format, writing WAV, cutting, pause tightening, pitch.

use crate::config::SR;
use crate::dsp;
use std::path::Path;

pub type Result<T> = std::result::Result<T, String>;

/// Read a sound file (WAV, MP3, FLAC, OGG, M4A) as mono at `sr`.
pub fn read(path: &Path, sr: u32) -> Result<Vec<f32>> {
    let (x, s) = read_native(path)?;
    Ok(dsp::resample(&x, s, sr))
}

pub fn read_native(path: &Path) -> Result<(Vec<f32>, u32)> {
    let is_wav = path.extension().map(|e| e.eq_ignore_ascii_case("wav")).unwrap_or(false);
    if is_wav {
        if let Ok(r) = read_wav(path) {
            return Ok(r);
        }
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    decode_bytes(bytes, path.extension().and_then(|e| e.to_str()))
}

fn read_wav(path: &Path) -> std::result::Result<(Vec<f32>, u32), hound::Error> {
    let mut r = hound::WavReader::open(path)?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<std::result::Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<std::result::Result<_, _>>()?
        }
    };
    Ok((to_mono(&interleaved, ch), spec.sample_rate))
}

fn to_mono(interleaved: &[f32], ch: usize) -> Vec<f32> {
    if ch == 1 {
        return interleaved.to_vec();
    }
    interleaved.chunks(ch).map(|c| c.iter().sum::<f32>() / ch as f32).collect()
}

/// Decode any supported format from memory.
pub fn decode_bytes(bytes: Vec<u8>, ext: Option<&str>) -> Result<(Vec<f32>, u32)> {
    use symphonia::core::{codecs::audio::AudioDecoderOptions, errors::Error, formats::probe::Hint, formats::FormatOptions, formats::TrackType, io::MediaSourceStream, meta::MetadataOptions};
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    if let Some(e) = ext {
        hint.with_extension(e);
    }
    let unreadable = || "That file could not be read. Use a WAV, MP3, FLAC, OGG or M4A sound file.".to_string();
    let mut fmt = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|_| unreadable())?;
    let track = fmt.default_track(TrackType::Audio).ok_or("That file has no sound in it.")?;
    let tid = track.id;
    let params = track.codec_params.as_ref().and_then(|c| c.audio()).ok_or_else(unreadable)?.clone();
    let mut dec = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|_| "That sound format is not supported. Use WAV, MP3, FLAC, OGG or M4A.".to_string())?;
    let mut sr = params.sample_rate.unwrap_or(48000);
    let mut out = vec![];
    let mut buf: Vec<f32> = vec![];
    loop {
        let packet = match fmt.next_packet() {
            Ok(Some(p)) => p,
            _ => break,
        };
        if packet.track_id != tid {
            continue;
        }
        match dec.decode(&packet) {
            Ok(ab) => {
                sr = ab.spec().rate();
                let ch = ab.spec().channels().count().max(1);
                buf.resize(ab.samples_interleaved(), 0.0);
                ab.copy_to_slice_interleaved(&mut buf);
                out.extend(to_mono(&buf, ch));
            }
            Err(Error::DecodeError(_)) => continue,
            Err(_) => break,
        }
    }
    if out.is_empty() {
        return Err("That file has no sound in it.".into());
    }
    Ok((out, sr))
}

pub fn write(path: &Path, x: &[f32], sr: u32, bits: u16) -> Result<()> {
    let spec = hound::WavSpec { channels: 1, sample_rate: sr, bits_per_sample: bits, sample_format: hound::SampleFormat::Int };
    let tmp = path.with_extension("wav.tmp");
    {
        let mut w = hound::WavWriter::create(&tmp, spec).map_err(|e| e.to_string())?;
        let full = ((1i64 << (bits - 1)) - 1) as f32;
        for &v in x {
            w.write_sample((v.clamp(-1.0, 1.0) * full).round() as i32).map_err(|e| e.to_string())?;
        }
        w.finalize().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

pub fn wav_seconds(path: &Path) -> f64 {
    hound::WavReader::open(path).map(|r| r.duration() as f64 / r.spec().sample_rate as f64).unwrap_or(0.0)
}

/// Loudness of each step (default 10 ms hop, 25 ms window), in dB.
pub fn frame_db(x: &[f32], sr: u32, hop: f32, win: f32) -> Vec<f32> {
    let (h, w) = (((sr as f32) * hop) as usize, ((sr as f32) * win) as usize);
    let h = h.max(1);
    let n = if x.len() < w { 1 } else { 1 + (x.len() - w) / h };
    (0..n)
        .map(|i| {
            let s = &x[(i * h).min(x.len())..(i * h + w).min(x.len())];
            let e = s.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / w as f64;
            (10.0 * (e + 1e-12).log10()) as f32
        })
        .collect()
}

/// For each 10 ms step: does it contain voice rather than room noise?
pub fn speech_mask(x: &[f32], sr: u32) -> (Vec<bool>, Vec<f32>) {
    let db = frame_db(x, sr, 0.010, 0.025);
    let floor = dsp::percentile(&db, 10.0);
    let top = dsp::percentile(&db, 95.0);
    let thr = (floor + 8.0).max(top - 35.0).min(top - 6.0);
    let raw: Vec<bool> = db.iter().map(|&d| d > thr).collect();
    // bridge tiny gaps, drop tiny blips (median of 5)
    let m = (0..raw.len())
        .map(|i| {
            let c = (i.saturating_sub(2)..(i + 3).min(raw.len())).filter(|&j| raw[j]).count();
            c >= 3
        })
        .collect();
    (m, db)
}

fn quietest(db: &[f32], centre: f32, lo_s: f32, hi_s: f32) -> f32 {
    let hop = 0.010;
    let lo = (lo_s / hop).max(0.0) as usize;
    let hi = ((hi_s / hop) as isize).min(db.len() as isize - 1);
    if hi <= lo as isize {
        return centre.clamp(lo_s, hi_s);
    }
    let seg = &db[lo..=hi as usize];
    let k = seg.iter().enumerate().fold(0, |b, (i, &v)| if v < seg[b] { i } else { b });
    (lo + k) as f32 * hop + 0.012
}

/// Remove (start, end) spans in seconds; edges move to the quietest nearby moment and joins are crossfaded.
pub fn cut(x: &[f32], spans: &[(f32, f32)], sr: u32) -> (Vec<f32>, Vec<(f32, f32)>) {
    if spans.is_empty() {
        return (x.to_vec(), vec![]);
    }
    let db = frame_db(x, sr, 0.010, 0.025);
    let dur = x.len() as f32 / sr as f32;
    let mut s: Vec<(f32, f32)> = spans.iter().filter(|(a, b)| b > a).map(|&(a, b)| (a.max(0.0), b.min(dur))).collect();
    s.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let mut merged: Vec<(f32, f32)> = vec![];
    for (a, b) in s {
        match merged.last_mut() {
            Some(m) if a <= m.1 + 0.03 => m.1 = m.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    let mut refined = vec![];
    for (a, b) in merged {
        let reach = 0.12f32.min((b - a) / 3.0);
        let a2 = if a > 0.02 { quietest(&db, a, a - 0.10, a + reach) } else { 0.0 };
        let b2 = if b < dur - 0.02 { quietest(&db, b, b - reach, b + 0.04) } else { dur };
        if b2 - a2 > 0.03 {
            refined.push((a2, b2));
        }
    }
    let mut keep = vec![];
    let mut pos = 0.0;
    for &(a, b) in &refined {
        keep.push((pos, a));
        pos = b;
    }
    keep.push((pos, dur));
    let pieces: Vec<&[f32]> = keep
        .iter()
        .filter(|(a, b)| b - a > 0.005)
        .map(|&(a, b)| &x[((a * sr as f32) as usize).min(x.len())..((b * sr as f32) as usize).min(x.len())])
        .collect();
    (join(&pieces, sr, 0.012), refined)
}

/// Moments between lo and hi seconds where the voice dips (good places to cut), quietest first.
pub fn quiet_spots(x: &[f32], lo_s: f32, hi_s: f32, sr: u32) -> Vec<f32> {
    let db = frame_db(x, sr, 0.005, 0.020);
    if db.len() < 5 {
        return vec![];
    }
    let sm: Vec<f32> = (0..db.len())
        .map(|i| {
            let s: f32 = (i as isize - 2..=i as isize + 2).map(|j| if j >= 0 && (j as usize) < db.len() { db[j as usize] } else { 0.0 }).sum();
            s / 5.0
        })
        .collect();
    let lo = ((lo_s / 0.005).max(1.0)) as usize;
    let hi = ((hi_s / 0.005) as isize).min(sm.len() as isize - 2);
    let mut spots = vec![];
    let mut i = lo as isize;
    while i <= hi {
        let k = i as usize;
        if sm[k] <= sm[k - 1] && sm[k] < sm[k + 1] {
            spots.push((sm[k], k as f32 * 0.005 + 0.010));
        }
        i += 1;
    }
    spots.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    spots.into_iter().map(|(_, t)| t).collect()
}

/// Take out exactly a..b seconds and crossfade the join.
pub fn remove(x: &[f32], a: f32, b: f32, sr: u32) -> Vec<f32> {
    let ia = ((a * sr as f32) as usize).min(x.len());
    let ib = ((b * sr as f32) as usize).min(x.len());
    join(&[&x[..ia], &x[ib..]], sr, 0.012)
}

pub fn join(pieces: &[&[f32]], sr: u32, fade: f32) -> Vec<f32> {
    let n = (sr as f32 * fade) as usize;
    let mut out: Vec<f32> = vec![];
    for p in pieces.iter().filter(|p| !p.is_empty()) {
        if out.is_empty() {
            out.extend_from_slice(p);
            continue;
        }
        let k = n.min(out.len()).min(p.len());
        if k > 1 {
            let start = out.len() - k;
            for j in 0..k {
                let r = j as f32 / (k - 1) as f32;
                out[start + j] = out[start + j] * (1.0 - r) + p[j] * r;
            }
            out.extend_from_slice(&p[k..]);
        } else {
            out.extend_from_slice(p);
        }
    }
    out
}

/// Shorten long silences and trim silence at both ends. Returns audio and seconds removed.
pub fn tighten(x: &[f32], sr: u32, max_pause: f32, keep_pause: f32) -> (Vec<f32>, f32) {
    let edge = 0.12;
    if x.len() < sr as usize / 5 {
        return (x.to_vec(), 0.0);
    }
    let (m, _) = speech_mask(x, sr);
    let Some(first) = m.iter().position(|&v| v) else { return (x.to_vec(), 0.0) };
    let last = m.len() - m.iter().rev().position(|&v| v).unwrap();
    let hop = 0.010;
    let dur = x.len() as f32 / sr as f32;
    let mut spans = vec![];
    let start = first as f32 * hop - edge;
    if start > 0.02 {
        spans.push((0.0, start));
    }
    let mut i = first;
    while i < last {
        if !m[i] {
            let mut j = i;
            while j < last && !m[j] {
                j += 1;
            }
            let gap = (j - i) as f32 * hop;
            if gap > max_pause {
                let extra = gap - keep_pause;
                let mid = (i + j) as f32 / 2.0 * hop;
                spans.push((mid - extra / 2.0, mid + extra / 2.0));
            }
            i = j;
        } else {
            i += 1;
        }
    }
    let end = last as f32 * hop + edge + 0.02;
    if end < dur - 0.02 {
        spans.push((end, dur));
    }
    let mut pieces: Vec<&[f32]> = vec![];
    let mut pos = 0usize;
    for (a, b) in spans {
        let ia = ((a * sr as f32) as usize).clamp(pos, x.len());
        pieces.push(&x[pos..ia]);
        pos = ((b * sr as f32) as usize).min(x.len()).max(ia);
    }
    pieces.push(&x[pos..]);
    let y = join(&pieces, sr, 0.015);
    let removed = (x.len() - y.len().min(x.len())) as f32 / sr as f32;
    (y, removed)
}

pub fn fade_edges(x: &mut [f32], sr: u32, ms: f32) {
    let n = ((sr as f32 * ms / 1000.0) as usize).min(x.len() / 2);
    if n > 1 {
        let len = x.len();
        for i in 0..n {
            let r = i as f32 / (n - 1) as f32;
            x[i] *= r;
            x[len - 1 - i] *= r;
        }
    }
}

pub struct Melody {
    pub spread: f32,
    pub pitch_hz: f32,
}

/// How much the voice moves up and down (semitone spread) and its typical pitch.
pub fn melody(x: &[f32], sr: u32) -> Option<Melody> {
    let y = dsp::resample(x, sr, 16000);
    let (m, _) = speech_mask(&y, 16000);
    let (w, h) = (640usize, 160usize);
    let (lo, hi) = (16000 / 400, 16000 / 70);
    let mut f0 = vec![];
    let mut i = 0;
    while i + w < y.len() {
        if m[(i / h).min(m.len() - 1)] {
            let seg = &y[i..i + w];
            let mu = dsp::mean(seg);
            let s: Vec<f32> = seg.iter().map(|v| v - mu).collect();
            let ac0: f32 = s.iter().map(|v| v * v).sum();
            if ac0 > 0.0 {
                let (mut best, mut bk) = (f32::MIN, lo);
                for k in lo..hi {
                    let a: f32 = (0..w - k).map(|j| s[j] * s[j + k]).sum::<f32>() / ac0;
                    if a > best {
                        best = a;
                        bk = k;
                    }
                }
                if best > 0.45 {
                    f0.push(16000.0 / bk as f32);
                }
            }
        }
        i += h * 2;
    }
    if f0.len() < 12 {
        return None;
    }
    let st: Vec<f32> = f0.iter().map(|f| 12.0 * f.log2()).collect();
    let med = dsp::median(&st);
    let st: Vec<f32> = st.into_iter().filter(|v| (v - med).abs() < 12.0).collect();
    Some(Melody { spread: dsp::std(&st), pitch_hz: 2f32.powf(dsp::median(&st) / 12.0) })
}

pub fn seconds(x: &[f32]) -> f32 {
    x.len() as f32 / SR as f32
}

/// Split long audio into pieces no longer than `longest` seconds, cutting at the quietest moment
/// between 45% and 100% of that length, so no word is cut in half.
pub fn pieces(x: &[f32], sr: u32, longest: f32) -> Vec<(usize, usize)> {
    let n = ((longest * sr as f32) as usize).max(1);
    let h = (sr / 100).max(1) as usize;
    let (mut out, mut start) = (vec![], 0);
    while x.len() - start > n {
        let (lo, hi) = (start + n * 45 / 100, start + n);
        let e: Vec<f32> = x[lo..hi].chunks(h).map(|c| c.iter().map(|v| v * v).sum::<f32>()).collect();
        let k = e.iter().enumerate().skip(1).take(e.len().saturating_sub(2)).min_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i);
        let cut = k.map(|i| lo + i * h + h / 2).unwrap_or(hi);
        out.push((start, cut));
        start = cut;
    }
    out.push((start, x.len()));
    out
}
