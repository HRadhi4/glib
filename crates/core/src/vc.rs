//! The converter: gives the reader's speech the person's own voice, learned from their voice samples.
//!
//! "Natural" - Chatterbox voice conversion (Resemble AI, MIT): fresh speech in your voice from a
//! 10-second prompt; always clean, only partly your voice.
//! "Closest to my voice" - kNN-VC (Baas et al., MIT): rebuilds each moment of speech from the
//! closest sounds in your own recordings; most like you, but needs several minutes of clean samples.
//! Glib picks automatically from the length and quality of the samples (Settings can override).

use crate::{audio::{self, Result}, config::{self, Settings}, dsp, engines, models, tts};
use ndarray::{Array2, Axis};
use ort::session::Session;
use ort::value::Tensor;
use std::path::PathBuf;
use std::sync::Mutex;

pub const SR: u32 = 24000;
const PROMPT_S: f32 = 10.0;
const PIECE_S: f32 = 9.0;
pub const MATCH_MINUTES: f32 = 5.0;

fn oe(e: ort::Error) -> String {
    e.to_string()
}

pub fn voice_files() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(config::voice_dir())
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            n.starts_with("sample_") && n.ends_with(".wav")
        }).collect())
        .unwrap_or_default();
    v.sort();
    v
}

pub fn voice_minutes() -> f32 {
    voice_files().iter().map(|p| audio::wav_seconds(p) as f32).sum::<f32>() / 60.0
}

fn signature() -> String {
    voice_files().iter().map(|p| {
        let m = p.metadata().ok();
        let size = m.as_ref().map(|m| m.len()).unwrap_or(0);
        let t = m.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        format!("{}:{size}:{t}", p.file_name().unwrap().to_string_lossy())
    }).collect::<Vec<_>>().join("|")
}

fn peak_norm(x: &[f32], peak: f32) -> Vec<f32> {
    let m = dsp::peak(x);
    if m > 1e-4 { x.iter().map(|v| v * peak / m).collect() } else { x.to_vec() }
}

// ------------------------------------------------------------------ small binary cache files
fn save_cache(path: &PathBuf, sig: &str, arrays: &[(&[usize], &[f32])]) {
    let mut b = vec![];
    b.extend((sig.len() as u32).to_le_bytes());
    b.extend(sig.as_bytes());
    for (shape, data) in arrays {
        b.extend((shape.len() as u32).to_le_bytes());
        for s in *shape {
            b.extend((*s as u64).to_le_bytes());
        }
        for v in *data {
            b.extend(v.to_le_bytes());
        }
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, b).is_ok() {
        let _ = std::fs::rename(tmp, path);
    }
}

fn load_cache(path: &PathBuf, sig: &str, count: usize) -> Option<Vec<(Vec<usize>, Vec<f32>)>> {
    let b = std::fs::read(path).ok()?;
    let mut o = 0usize;
    let mut take = |n: usize| -> Option<&[u8]> { let s = b.get(o..o + n)?; o += n; Some(s) };
    let sl = u32::from_le_bytes(take(4)?.try_into().ok()?) as usize;
    if take(sl)? != sig.as_bytes() {
        return None;
    }
    let mut out = vec![];
    for _ in 0..count {
        let nd = u32::from_le_bytes(take(4)?.try_into().ok()?) as usize;
        let mut shape = vec![];
        for _ in 0..nd {
            shape.push(u64::from_le_bytes(take(8)?.try_into().ok()?) as usize);
        }
        let n: usize = shape.iter().product();
        let data = take(n * 4)?.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        out.push((shape, data));
    }
    Some(out)
}

// ------------------------------------------------------------------ natural engine (Chatterbox)
struct Natural {
    key: String,
    enc: Session,
    dec: Session,
}
struct VoiceRef {
    sig: String,
    tokens: Vec<i64>,
    xvec: (Vec<usize>, Vec<f32>),
    feat: (Vec<usize>, Vec<f32>),
}
static NATURAL: Mutex<Option<Natural>> = Mutex::new(None);
static REF: Mutex<Option<VoiceRef>> = Mutex::new(None);

fn natural_files(s: &Settings) -> (PathBuf, PathBuf) {
    if s.str("voice_quality") == "highest" {
        (models::path("converter_enc_hq"), models::path("converter_dec_hq"))
    } else {
        (models::path("converter_enc"), models::path("converter_dec"))
    }
}

fn with_natural<T>(s: &Settings, f: impl FnOnce(&mut Natural) -> Result<T>) -> Result<T> {
    let (e, d) = natural_files(s);
    let key = format!("{}|{}", e.display(), d.display());
    let mut g = NATURAL.lock().unwrap();
    if g.as_ref().map(|n| n.key != key).unwrap_or(true) {
        *g = None;
        *g = Some(Natural { key, enc: engines::session(&e, s.threads())?, dec: engines::session(&d, s.threads())? });
    }
    f(g.as_mut().unwrap())
}

type Encoded = (Vec<i64>, (Vec<usize>, Vec<f32>), (Vec<usize>, Vec<f32>));

fn encode(n: &mut Natural, x24: &[f32]) -> Result<Encoded> {
    let out = n.enc.run(ort::inputs!["audio_values" => Tensor::from_array(([1usize, x24.len()], x24.to_vec())).map_err(oe)?]).map_err(oe)?;
    let (_, tokens) = out[1].try_extract_tensor::<i64>().map_err(oe)?;
    let shape = |i: usize| -> Result<(Vec<usize>, Vec<f32>)> {
        let (sh, d) = out[i].try_extract_tensor::<f32>().map_err(oe)?;
        Ok((sh.iter().map(|v| *v as usize).collect(), d.to_vec()))
    };
    Ok((tokens.to_vec(), shape(2)?, shape(3)?))
}

/// Start of the stretch with the most clean speech, and its score.
fn best_window(x: &[f32], sr: u32, seconds: f32) -> (usize, f32) {
    let n = (seconds * sr as f32) as usize;
    if x.len() <= n {
        return (0, 0.0);
    }
    let (m, db) = audio::speech_mask(x, sr);
    let hop = (sr / 100) as usize;
    let floor = dsp::percentile(&db, 10.0);
    let (mut best, mut best_score) = (0, f32::MIN);
    let mut s = 0;
    while s + n < x.len() {
        let (a, b) = (s / hop, ((s + n) / hop).min(m.len()));
        let voiced: Vec<f32> = (a..b).filter(|&i| m[i]).map(|i| db[i]).collect();
        let frac = voiced.len() as f32 / (b - a).max(1) as f32;
        let loud = if voiced.is_empty() { 0.0 } else { dsp::median(&voiced) - floor };
        let clipped = x[s..s + n].iter().filter(|v| v.abs() > 0.985).count() as f32 / n as f32;
        let score = frac.min(0.85) * 40.0 + loud.min(45.0) - clipped * 5000.0;
        if score > best_score {
            best = s;
            best_score = score;
        }
        s += (sr / 2) as usize;
    }
    (best, best_score)
}

/// Study the voice samples once (cached until they change).
fn learn_voice(s: &Settings, progress: &dyn Fn(&str)) -> Result<()> {
    let sig = format!("{}#{}", signature(), natural_files(s).0.display());
    if signature().is_empty() {
        return Err("Rebuild needs to know your voice. Record a sample in the My Voice tab first.".into());
    }
    if REF.lock().unwrap().as_ref().map(|r| r.sig == sig).unwrap_or(false) {
        return Ok(());
    }
    let cache = config::voice_dir().join("voice_ref.bin");
    if let Some(a) = load_cache(&cache, &sig, 3) {
        let tokens = a[0].1.iter().map(|v| *v as i64).collect();
        *REF.lock().unwrap() = Some(VoiceRef { sig, tokens, xvec: a[1].clone(), feat: a[2].clone() });
        return Ok(());
    }
    let files = voice_files();
    let mut clips = vec![];
    for (i, p) in files.iter().enumerate() {
        progress(&format!("Studying your voice ({} of {})", i + 1, files.len()));
        let x = audio::read(p, SR)?;
        let (st, score) = best_window(&x, SR, PROMPT_S);
        let end = (st + (PROMPT_S * SR as f32) as usize).min(x.len());
        clips.push((score, peak_norm(&x[st..end], 0.85)));
    }
    clips.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (tokens, xvec, feat) = with_natural(s, |n| {
        let (t, x, f) = encode(n, &clips[0].1)?;
        let mut sum = x.1.clone();
        let mut k = 1.0;
        for c in clips.iter().skip(1).take(5) {
            let (_, xv, _) = encode(n, &c.1)?;
            sum.iter_mut().zip(&xv.1).for_each(|(a, b)| *a += b);
            k += 1.0;
        }
        sum.iter_mut().for_each(|v| *v /= k);
        Ok((t, (x.0, sum), f))
    })?;
    let tf: Vec<f32> = tokens.iter().map(|v| *v as f32).collect();
    save_cache(&cache, &sig, &[(&[tf.len()], &tf), (&xvec.0, &xvec.1), (&feat.0, &feat.1)]);
    *REF.lock().unwrap() = Some(VoiceRef { sig, tokens, xvec, feat });
    Ok(())
}

/// Split at the quietest moment between 45% and 100% of the longest allowed piece.
fn pieces(x: &[f32], sr: u32, longest: f32) -> Vec<(usize, usize)> {
    let n = (longest * sr as f32) as usize;
    let h = (sr / 100) as usize;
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

fn convert_natural(x: &[f32], sr: u32, s: &Settings, progress: &dyn Fn(&str)) -> Result<(Vec<f32>, u32)> {
    learn_voice(s, progress)?;
    let r = REF.lock().unwrap();
    let r = r.as_ref().unwrap();
    let x24 = peak_norm(&dsp::resample(x, sr, SR), 0.85);
    let parts = with_natural(s, |n| {
        let mut parts = vec![];
        for (a, b) in pieces(&x24, SR, PIECE_S) {
            if b - a < (SR / 10) as usize {
                continue;
            }
            let (t, _, _) = encode(n, &x24[a..b])?;
            let mut speech = r.tokens.clone();
            speech.extend(t);
            let out = n.dec.run(ort::inputs![
                "speech_tokens" => Tensor::from_array(([1usize, speech.len()], speech)).map_err(oe)?,
                "speaker_embeddings" => Tensor::from_array((r.xvec.0.clone(), r.xvec.1.clone())).map_err(oe)?,
                "speaker_features" => Tensor::from_array((r.feat.0.clone(), r.feat.1.clone())).map_err(oe)?,
            ]).map_err(oe)?;
            parts.push(out[0].try_extract_tensor::<f32>().map_err(oe)?.1.to_vec());
        }
        Ok(parts)
    })?;
    let refs: Vec<&[f32]> = parts.iter().map(|p| p.as_slice()).collect();
    Ok((audio::join(&refs, SR, 0.02), SR))
}

// ------------------------------------------------------------------ closest-to-my-voice engine (kNN-VC)
struct Match {
    enc: Session,
    voc: Session,
    pool: Option<(String, Array2<f32>, Array2<f32>)>, // (sig, pool, normalised pool)
}
static MATCH: Mutex<Option<Match>> = Mutex::new(None);

fn with_match<T>(s: &Settings, f: impl FnOnce(&mut Match) -> Result<T>) -> Result<T> {
    let mut g = MATCH.lock().unwrap();
    if g.is_none() {
        *g = Some(Match { enc: engines::session(&models::path("match_encoder"), s.threads())?,
                          voc: engines::session(&models::path("match_vocoder"), s.threads())?, pool: None });
    }
    f(g.as_mut().unwrap())
}

fn features(m: &mut Match, x16: &[f32]) -> Result<Array2<f32>> {
    let mut rows: Vec<f32> = vec![];
    for piece in x16.chunks(20 * 16000) {
        if piece.len() < 4000 {
            continue;
        }
        let out = m.enc.run(ort::inputs!["wav" => Tensor::from_array(([1usize, piece.len()], piece.to_vec())).map_err(oe)?]).map_err(oe)?;
        rows.extend_from_slice(out[0].try_extract_tensor::<f32>().map_err(oe)?.1);
    }
    Array2::from_shape_vec((rows.len() / 1024, 1024), rows).map_err(|e| e.to_string())
}

fn normalised(a: &Array2<f32>) -> Array2<f32> {
    let mut n = a.clone();
    for mut r in n.axis_iter_mut(Axis(0)) {
        let l = r.dot(&r).sqrt() + 1e-8;
        r.mapv_inplace(|v| v / l);
    }
    n
}

fn learn_match(m: &mut Match, progress: &dyn Fn(&str)) -> Result<()> {
    let sig = signature();
    if m.pool.as_ref().map(|p| p.0 == sig).unwrap_or(false) {
        return Ok(());
    }
    let cache = config::voice_dir().join("match_set.bin");
    let pool = if let Some(a) = load_cache(&cache, &sig, 1) {
        Array2::from_shape_vec((a[0].0[0], 1024), a[0].1.clone()).map_err(|e| e.to_string())?
    } else {
        let files = voice_files();
        let mut all: Vec<f32> = vec![];
        for (i, p) in files.iter().enumerate() {
            progress(&format!("Learning the details of your voice ({} of {})", i + 1, files.len()));
            let x = audio::read(p, 16000)?;
            let (mask, _) = audio::speech_mask(&x, 16000);
            let voiced: Vec<f32> = x.iter().enumerate().filter(|(j, _)| mask.get(j / 160).copied().unwrap_or(false)).map(|(_, v)| *v).collect();
            if voiced.len() > 8000 {
                all.extend(features(m, &peak_norm(&voiced, 0.7))?.iter());
            }
        }
        if all.is_empty() {
            return Err("Your voice samples have too little clear speech. Record a longer sample.".into());
        }
        let pool = Array2::from_shape_vec((all.len() / 1024, 1024), all).map_err(|e| e.to_string())?;
        save_cache(&cache, &sig, &[(&[pool.nrows(), 1024], pool.as_slice().unwrap())]);
        pool
    };
    let pn = normalised(&pool);
    m.pool = Some((sig, pool, pn));
    Ok(())
}

fn convert_match(x: &[f32], sr: u32, s: &Settings, progress: &dyn Fn(&str), topk: usize) -> Result<(Vec<f32>, u32)> {
    with_match(s, |m| {
        if signature().is_empty() {
            return Err("Rebuild needs to know your voice. Record a sample in the My Voice tab first.".into());
        }
        learn_match(m, progress)?;
        let q = features(m, &peak_norm(&dsp::resample(x, sr, 16000), 0.7))?;
        let (_, pool, pn) = m.pool.as_ref().unwrap();
        let sim = normalised(&q).dot(&pn.t()); // cosine similarity of every moment to every sound of yours
        let k = topk.min(pool.nrows()).max(1);
        let mut out = Array2::<f32>::zeros(q.raw_dim());
        for (i, row) in sim.axis_iter(Axis(0)).enumerate() {
            let mut idx: Vec<usize> = (0..row.len()).collect();
            idx.select_nth_unstable_by(k - 1, |a, b| row[*b].total_cmp(&row[*a]));
            let mut o = out.row_mut(i);
            for &j in &idx[..k] {
                o += &pool.row(j);
            }
            o.mapv_inplace(|v| v / k as f32);
        }
        let n = out.nrows();
        let o = m.voc.run(ort::inputs!["features" => Tensor::from_array(([1usize, n, 1024], out.into_raw_vec_and_offset().0)).map_err(oe)?]).map_err(oe)?;
        Ok((o[0].try_extract_tensor::<f32>().map_err(oe)?.1.to_vec(), 16000))
    })
}

// ------------------------------------------------------------------ choices
fn quality() -> serde_json::Map<String, serde_json::Value> {
    std::fs::read_to_string(config::voice_dir().join("quality.json")).ok()
        .and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// "natural" or "match".
pub fn engine_for(s: &Settings) -> &'static str {
    match s.str("voice_engine").as_str() {
        "natural" => return "natural",
        "match" => return "match",
        _ => {}
    }
    if voice_minutes() < MATCH_MINUTES {
        return "natural";
    }
    let bad = quality().values().any(|c| matches!(c.get("verdict").and_then(|v| v.as_str()), Some("warn") | Some("bad")));
    if bad { "natural" } else { "match" }
}

/// Reader speech in, the same words in the person's voice out.
pub fn convert(x: &[f32], sr: u32, s: &Settings, progress: &dyn Fn(&str)) -> Result<(Vec<f32>, u32)> {
    if engine_for(s) == "match" { convert_match(x, sr, s, progress, 8) } else { convert_natural(x, sr, s, progress) }
}

/// Reader (in the chosen accent) whose natural pitch is closest to the person's own voice.
pub fn pick_reader(s: &Settings) -> String {
    let chosen = s.str("base_voice");
    let voices = config::readers(s);
    if voices.iter().any(|v| v.0 == chosen) {
        return chosen;
    }
    let accent = s.accent();
    let fallback = config::default_reader(&accent).to_string();
    let cache = config::voice_dir().join(format!("reader_match_{accent}.json"));
    let sig = signature();
    if let Some(d) = std::fs::read_to_string(&cache).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) {
        if d["sig"] == sig.as_str() {
            if let Some(v) = d["voice"].as_str() {
                return v.to_string();
            }
        }
    }
    let mine: Vec<f32> = voice_files().iter().take(3).filter_map(|p| audio::read_native(p).ok())
        .filter_map(|(x, r)| audio::melody(&x, r)).map(|m| m.pitch_hz).collect();
    if mine.is_empty() {
        return fallback;
    }
    let target = dsp::median(&mine);
    let (mut best, mut gap) = (fallback, f32::MAX);
    for (v, _) in voices {
        if let Ok(r) = tts::read_aloud("Good morning. Today we will look at a few simple ideas, one step at a time.", s, Some(v)) {
            if let Some(m) = audio::melody(&r.audio, r.sr) {
                let g = (12.0 * (m.pitch_hz / target).log2()).abs();
                if g < gap {
                    best = v.to_string();
                    gap = g;
                }
            }
        }
    }
    let _ = std::fs::write(&cache, serde_json::json!({"sig": sig, "voice": best, "your_pitch_hz": target.round()}).to_string());
    best
}

/// Study the voice samples ahead of time for the engine Rebuild will use (cached).
pub fn learn(s: &Settings, progress: &dyn Fn(&str)) -> Result<()> {
    if engine_for(s) == "match" {
        with_match(s, |m| learn_match(m, progress))
    } else {
        learn_voice(s, progress)
    }
}
