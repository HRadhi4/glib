//! Downloads the voice engines once (resumable, checksum-verified). After that Glib works offline.

use crate::config::{self, Settings};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Mutex;

const GH: &str = "https://github.com";
const HF: &str = "https://huggingface.co";
const PARAKEET: &str = "sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8";
const CB_Q8: &str = "TigreGotico/voiceclonnx-chatterbox/resolve/main/onnx";
const CB_FP32: &str = "onnx-community/chatterbox-ONNX/resolve/main/onnx";
const KNN: &str = "https://raw.githubusercontent.com/HRadhi4/glib/models";

pub struct Item {
    pub name: &'static str,
    pub urls: Vec<String>, // several = one file stored in parts
    pub target: &'static str,
    pub mb: u32,
    pub about: &'static str,
    pub sha256: Option<&'static str>,
}

pub fn items() -> Vec<Item> {
    let it = |name, urls: Vec<String>, target, mb, about, sha256| Item { name, urls, target, mb, about, sha256 };
    vec![
        it("listener", vec![format!("{GH}/k2-fsa/sherpa-onnx/releases/download/asr-models/{PARAKEET}.tar.bz2")], PARAKEET, 630,
           "Listens to your recording and compares it with the script", None),
        it("denoiser", vec![format!("{GH}/k2-fsa/sherpa-onnx/releases/download/speech-enhancement-models/dpdfnet2_48khz_hr.onnx")],
           "dpdfnet2_48khz_hr.onnx", 11, "Removes background noise at full studio quality", None),
        it("reader", vec![format!("{GH}/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/kokoro-v1.0.onnx")],
           "kokoro-v1.0.onnx", 310, "Reader used by Rebuild (British and American voices)", None),
        it("reader_voices", vec![format!("{GH}/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/voices-v1.0.bin")],
           "voices-v1.0.bin", 27, "Reader voices", None),
        it("converter_enc", vec![format!("{HF}/{CB_Q8}/speech_encoder_q8.onnx")], "chatterbox/speech_encoder_q8.onnx", 216, "Learns your voice", None),
        it("converter_dec", vec![format!("{HF}/{CB_Q8}/conditional_decoder_q8.onnx")], "chatterbox/conditional_decoder_q8.onnx", 252, "Speaks in your voice", None),
        it("converter_enc_hq", vec![format!("{HF}/{CB_FP32}/speech_encoder.onnx")], "chatterbox/speech_encoder.onnx", 2, "Learns your voice (highest quality)", None),
        it("converter_enc_hq_data", vec![format!("{HF}/{CB_FP32}/speech_encoder.onnx_data")], "chatterbox/speech_encoder.onnx_data", 565, "Learns your voice (highest quality)", None),
        it("converter_dec_hq", vec![format!("{HF}/{CB_FP32}/conditional_decoder.onnx")], "chatterbox/conditional_decoder.onnx", 2, "Speaks in your voice (highest quality)", None),
        it("converter_dec_hq_data", vec![format!("{HF}/{CB_FP32}/conditional_decoder.onnx_data")], "chatterbox/conditional_decoder.onnx_data", 516, "Speaks in your voice (highest quality)", None),
        it("match_encoder", (0..6).map(|k| format!("{KNN}/wavlm_l6.onnx.part{k}")).collect(), "knnvc/wavlm_l6.onnx", 355,
           "Learns the details of your voice", Some("1bc97c76007ac45f1e6058f0d4b4e80021c9fadda09a313d46661acc1d626f2f")),
        it("match_vocoder", vec![format!("{KNN}/hifigan_prematched.onnx")], "knnvc/hifigan_prematched.onnx", 66,
           "Rebuilds your voice from those details", Some("29fb33b0ea692927937b33e773062867b7bb1874dd259df69d33daaf4099b307")),
    ]
}

fn item(name: &str) -> Item {
    items().into_iter().find(|i| i.name == name).expect("known engine")
}

pub fn path(name: &str) -> PathBuf {
    config::models_dir().join(item(name).target)
}

pub fn have(name: &str) -> bool {
    let p = path(name);
    if p.is_dir() {
        p.read_dir().map(|mut d| d.next().is_some()).unwrap_or(false)
    } else {
        p.metadata().map(|m| m.len() > 1000).unwrap_or(false)
    }
}

pub const POLISH: &[&str] = &["listener", "denoiser"];

pub fn rebuild_set(s: &Settings) -> Vec<&'static str> {
    let mut v = vec!["reader", "reader_voices"];
    if s.str("voice_quality") == "highest" {
        v.extend(["converter_enc_hq", "converter_enc_hq_data", "converter_dec_hq", "converter_dec_hq_data"]);
    } else {
        v.extend(["converter_enc", "converter_dec"]);
    }
    v.extend(["match_encoder", "match_vocoder"]);
    v
}

pub fn needed(s: &Settings) -> Vec<&'static str> {
    let mut v = POLISH.to_vec();
    v.extend(rebuild_set(s));
    v
}

#[derive(Default, Clone)]
pub struct Progress {
    pub running: bool,
    pub current: Option<String>,
    pub done_mb: u64,
    pub total_mb: u64,
    pub error: Option<String>,
}
pub static PROGRESS: Mutex<Progress> = Mutex::new(Progress { running: false, current: None, done_mb: 0, total_mb: 0, error: None });

pub fn status(s: &Settings) -> Value {
    let need = needed(s);
    let all = items();
    let p = PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    json!({
        "items": need.iter().map(|n| { let i = all.iter().find(|i| i.name == *n).unwrap(); json!({"name": n, "about": i.about, "mb": i.mb, "ready": have(n)}) }).collect::<Vec<_>>(),
        "polish_ready": have("listener"),
        "rebuild_ready": rebuild_set(s).iter().all(|n| have(n)) && have("listener"),
        "missing_mb": need.iter().filter(|n| !have(n)).map(|n| all.iter().find(|i| i.name == *n).unwrap().mb).sum::<u32>(),
        "progress": {"running": p.running, "current": p.current, "done_mb": p.done_mb, "total_mb": p.total_mb, "error": p.error},
    })
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(30)))
        .timeout_recv_body(Some(std::time::Duration::from_secs(120)))
        .user_agent("Glib")
        .build()
        .into()
}

/// Download one URL to `dest`, continuing a partial download if there is one.
fn fetch(url: &str, dest: &std::path::Path, label: &str) -> Result<(), String> {
    let part = dest.with_extension(format!("{}part", dest.extension().map(|e| format!("{}.", e.to_string_lossy())).unwrap_or_default()));
    let have = part.metadata().map(|m| m.len()).unwrap_or(0);
    let mut req = agent().get(url);
    if have > 0 {
        req = req.header("Range", &format!("bytes={have}-"));
    }
    let resp = req.call().map_err(|e| e.to_string())?;
    let resumed = have > 0 && resp.status() == 206;
    let len: u64 = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    let start = if resumed { have } else { 0 };
    let total = start + len;
    {
        let mut p = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
        p.current = Some(label.to_string());
        p.done_mb = start / 1_000_000;
        p.total_mb = total / 1_000_000;
    }
    let mut f = std::fs::OpenOptions::new().create(true).write(true).append(resumed).truncate(!resumed).open(&part).map_err(|e| e.to_string())?;
    let mut body = resp.into_body();
    let mut reader = body.as_reader();
    let mut buf = vec![0u8; 1 << 20];
    let mut got = start;
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        got += n as u64;
        PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).done_mb = got / 1_000_000;
    }
    drop(f);
    if len > 0 && got < total {
        return Err("the download stopped early".into());
    }
    std::fs::rename(&part, dest).map_err(|e| e.to_string())
}

fn sha256_file(p: &std::path::Path) -> Result<String, String> {
    let mut f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 22];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn get(it: &Item) -> Result<(), String> {
    let dest = config::models_dir().join(it.target);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if it.urls[0].ends_with(".tar.bz2") {
        let archive = config::models_dir().join(format!("{}.tar.bz2", it.name));
        if !archive.exists() {
            fetch(&it.urls[0], &archive, it.about)?;
        }
        PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).current = Some("Unpacking".into());
        let f = std::fs::File::open(&archive).map_err(|e| e.to_string())?;
        tar::Archive::new(bzip2::read::BzDecoder::new(f)).unpack(config::models_dir()).map_err(|e| format!("unpacking failed: {e}"))?;
        let _ = std::fs::remove_file(archive);
        return Ok(());
    }
    let tmp = dest.with_extension("joined");
    if it.urls.len() == 1 {
        fetch(&it.urls[0], &tmp, it.about)?;
    } else {
        let mut pieces = vec![];
        for (k, u) in it.urls.iter().enumerate() {
            let p = dest.with_extension(format!("piece{k}"));
            if !p.exists() {
                fetch(u, &p, it.about)?;
            }
            pieces.push(p);
        }
        PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).current = Some("Checking the download".into());
        let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        for p in &pieces {
            std::io::copy(&mut std::fs::File::open(p).map_err(|e| e.to_string())?, &mut out).map_err(|e| e.to_string())?;
        }
        for p in &pieces {
            let _ = std::fs::remove_file(p);
        }
    }
    if let Some(want) = it.sha256 {
        if sha256_file(&tmp)? != want {
            let _ = std::fs::remove_file(&tmp);
            return Err("a downloaded file was damaged; it will be fetched again".into());
        }
    }
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())
}

/// Fetch whatever is missing. Safe to call again after an interruption.
pub fn download_all(only: Option<Vec<&'static str>>) {
    {
        let mut p = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
        if p.running {
            return;
        }
        *p = Progress { running: true, ..Default::default() };
    }
    let names = only.unwrap_or_else(|| needed(&config::load()));
    let mut err = None;
    for it in items().into_iter().filter(|i| names.contains(&i.name)) {
        if !have(it.name) {
            if let Err(e) = get(&it) {
                err = Some(format!("Download stopped ({e}). Check the internet connection and press Download again; it continues where it stopped."));
                break;
            }
        }
    }
    let mut p = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
    p.running = false;
    p.current = None;
    p.error = err;
}

pub fn download_in_background() {
    std::thread::spawn(|| download_all(None));
}
