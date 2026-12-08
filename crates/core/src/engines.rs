//! The speech engines: listening (Parakeet), noise removal (DPDFNet), and the shared ONNX Runtime
//! used by the reader and the voice engines. One copy of ONNX Runtime serves everything.

use crate::align::Heard;
use crate::config::{self, Settings};
use crate::{audio, dsp, models};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Find the ONNX Runtime library shipped next to Glib.
pub fn ort_library() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("GLIB_ORT") {
        return Some(PathBuf::from(p));
    }
    let names: &[&str] = if cfg!(windows) { &["onnxruntime.dll"] } else if cfg!(target_os = "macos") { &["libonnxruntime.dylib"] } else { &["libonnxruntime.so"] };
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let mut dirs = vec![exe_dir.clone(), exe_dir.join("lib"), exe_dir.join("..").join("lib")];
    if let Ok(d) = std::env::var("SHERPA_ONNX_LIB_DIR") {
        dirs.push(PathBuf::from(d));
    }
    for d in dirs {
        for n in names {
            if d.join(n).exists() {
                return Some(d.join(n));
            }
        }
    }
    None
}

/// Load ONNX Runtime once. Every model session goes through this one environment.
pub fn ort_env() -> Result<&'static ort::environment::Environment, String> {
    static ENV: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        let lib = ort_library().ok_or("A part of Glib is missing (onnxruntime). Reinstall Glib to repair it.")?;
        let b = ort::init_from(&lib).map_err(|e| format!("Could not load the voice engine runtime: {e}"))?;
        b.with_name("glib").build().map_err(|e| format!("Could not start the voice engine runtime: {e}"))
    })
    .as_ref()
    .map_err(|e| e.clone())
}

pub fn session(path: &std::path::Path, threads: usize) -> Result<ort::session::Session, String> {
    let env = ort_env()?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let err = |e: String| format!("Could not open a voice engine ({name}): {e}");
    let b = ort::session::Session::builder(env).map_err(|e| err(e.to_string()))?;
    let b = b.with_optimization_level(ort::session::builder::GraphOptimizationLevel::Level3).map_err(|e| err(e.to_string()))?;
    let mut b = b.with_intra_threads(threads).map_err(|e| err(e.to_string()))?;
    b.commit_from_file(path).map_err(|e| err(e.to_string()))
}

// ------------------------------------------------------------------ listening
static ASR: Mutex<Option<sherpa_onnx::OfflineRecognizer>> = Mutex::new(None);

fn recognizer(threads: usize) -> Result<std::sync::MutexGuard<'static, Option<sherpa_onnx::OfflineRecognizer>>, String> {
    let mut g = ASR.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        let d = models::path("listener");
        let f = |n: &str| Some(d.join(n).to_string_lossy().into_owned());
        let mut cfg = sherpa_onnx::OfflineRecognizerConfig::default();
        cfg.model_config.transducer = sherpa_onnx::OfflineTransducerModelConfig {
            encoder: f("encoder.int8.onnx"), decoder: f("decoder.int8.onnx"), joiner: f("joiner.int8.onnx"),
        };
        cfg.model_config.tokens = f("tokens.txt");
        cfg.model_config.model_type = Some("nemo_transducer".into());
        cfg.model_config.num_threads = threads as i32;
        *g = Some(sherpa_onnx::OfflineRecognizer::create(&cfg).ok_or("The listening engine could not start. Download the voice engines again.")?);
    }
    Ok(g)
}

/// Words heard in a recording, with times in seconds.
pub fn listen(x: &[f32], sr: u32, s: &Settings) -> Result<Vec<Heard>, String> {
    let x16 = dsp::resample(x, sr, 16000);
    let peak = dsp::peak(&x16);
    if peak < 1e-4 {
        return Ok(vec![]);
    }
    let x16: Vec<f32> = x16.iter().map(|v| v / peak * 0.7).collect();
    let g = recognizer(s.threads())?;
    let rec = g.as_ref().unwrap();
    // long takes are heard in pieces of up to 14 s, cut at pauses: on longer stretches the
    // listener tends to skip words, especially when phrases repeat
    let mut out: Vec<Heard> = vec![];
    for (off, end) in audio::pieces(&x16, 16000, 14.0) {
        let piece = &x16[off..end];
        if piece.len() >= 1600 {
            let st = rec.create_stream();
            st.accept_waveform(16000, piece);
            rec.decode(&st);
            if let Some(r) = st.get_result() {
                let ts = r.timestamps.unwrap_or_default();
                let du = r.durations.unwrap_or_default();
                let mut cur: Option<Heard> = None;
                for (i, tok) in r.tokens.iter().enumerate() {
                    let t = off as f32 / 16000.0 + ts.get(i).copied().unwrap_or(0.0);
                    let end = t + du.get(i).copied().filter(|d| *d > 0.0).unwrap_or(0.08);
                    let new_word = tok.starts_with(' ') || tok.starts_with('\u{2581}') || cur.is_none();
                    let clean = tok.trim_start_matches([' ', '\u{2581}']);
                    if new_word {
                        if let Some(c) = cur.take() {
                            if !c.word.trim().is_empty() {
                                out.push(c);
                            }
                        }
                        cur = Some(Heard { word: clean.to_string(), start: t, end });
                    } else if let Some(c) = cur.as_mut() {
                        c.word.push_str(clean);
                        c.end = end;
                    }
                }
                if let Some(c) = cur {
                    if !c.word.trim().is_empty() {
                        out.push(c);
                    }
                }
            }
        }
    }
    let dur = x16.len() as f32 / 16000.0;
    let mut out: Vec<Heard> = out.into_iter().filter(|w| w.word.chars().any(|c| c.is_alphanumeric())).collect();
    for i in 0..out.len() {
        let next = if i + 1 < out.len() { out[i + 1].start } else { dur };
        let s0 = out[i].start;
        out[i].end = out[i].end.max(s0 + 0.04).min(next.max(s0 + 0.04));
    }
    Ok(out)
}

// ------------------------------------------------------------------ noise removal
static DENOISERS: Mutex<Vec<(i32, sherpa_onnx::OfflineSpeechDenoiser)>> = Mutex::new(Vec::new());

/// How far noise may be pushed down, in dB (0 = no limit). A cap keeps the voice natural.
fn attenuation(level: &str) -> Option<f32> {
    match level {
        "off" => None,
        "gentle" => Some(12.0),
        "strong" => Some(0.0),
        _ => Some(20.0),
    }
}

/// Neural noise removal (DPDFNet, full band 48 kHz). Returns the input unchanged when off.
pub fn denoise(x: &[f32], sr: u32, level: &str, threads: usize) -> Result<Vec<f32>, String> {
    let Some(att) = attenuation(level) else { return Ok(x.to_vec()) };
    if x.len() < sr as usize / 4 || !models::have("denoiser") {
        return Ok(x.to_vec());
    }
    let mut list = DENOISERS.lock().unwrap_or_else(|e| e.into_inner());
    let key = att as i32;
    if !list.iter().any(|(k, _)| *k == key) {
        let mut cfg = sherpa_onnx::OfflineSpeechDenoiserConfig::default();
        cfg.model.dpdfnet.model = Some(models::path("denoiser").to_string_lossy().into_owned());
        cfg.model.dpdfnet.attenuation_limit_db = att;
        cfg.model.num_threads = threads as i32;
        let d = sherpa_onnx::OfflineSpeechDenoiser::create(&cfg).ok_or("The noise removal engine could not start.")?;
        list.push((key, d));
    }
    let d = &list.iter().find(|(k, _)| *k == key).unwrap().1;
    let dsr = d.sample_rate() as u32;
    let y = dsp::resample(x, sr, dsr);
    let pad = (0.25 * dsr as f32) as usize; // warm-up so the first syllable is not eaten
    let mut padded = vec![0f32; pad];
    padded.extend_from_slice(&y);
    padded.extend(std::iter::repeat_n(0f32, pad));
    let r = d.run(&padded, dsr as i32);
    let end = (pad + y.len()).min(r.samples.len());
    let y = &r.samples[pad.min(end)..end];
    let mut y = dsp::resample(y, dsr, sr);
    y.resize(x.len(), 0.0);
    Ok(y)
}

pub fn threads() -> usize {
    config::load().threads()
}
