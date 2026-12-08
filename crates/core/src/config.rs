//! Paths and settings. Same files and folder as the earlier Glib, so existing data carries over:
//! %LOCALAPPDATA%\Glib on Windows (or GLIB_DATA when set).

use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub const SR: u32 = 48_000; // working sample rate for recordings and exports

pub fn data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Ok(d) = std::env::var("GLIB_DATA") {
            return PathBuf::from(d);
        }
        let base = std::env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_else(|_| ".".into());
                PathBuf::from(home).join(".local").join("share")
            });
        base.join("Glib")
    })
    .clone()
}

pub fn models_dir() -> PathBuf {
    std::env::var("GLIB_MODELS").map(PathBuf::from).unwrap_or_else(|_| data_dir().join("models"))
}
pub fn voice_dir() -> PathBuf {
    data_dir().join("voice")
}
pub fn projects_dir() -> PathBuf {
    data_dir().join("projects")
}
fn settings_file() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn ensure_dirs() {
    for d in [data_dir(), models_dir(), voice_dir(), projects_dir()] {
        let _ = std::fs::create_dir_all(d);
    }
}

pub fn cpu_threads() -> usize {
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    n.saturating_sub(1).max(2)
}

pub fn defaults() -> Value {
    json!({
        "accent": "british",          // accent Rebuild reads in: british | american
        "base_voice": "auto",         // reader Rebuild starts from (auto = closest to your pitch)
        "voice_engine": "auto",       // auto | natural | match ('closest to my voice')
        "voice_quality": "standard",  // natural engine: standard | highest
        "speed": 1.0,
        "denoise": "normal",          // off | gentle | normal | strong
        "loudness": "-16",            // LUFS target of the finished audio
        "max_pause": 0.60,            // pauses longer than this are shortened ...
        "keep_pause": 0.32,           // ... to this length (seconds)
        "line_gap": 0.45,             // silence between lines in the export
        "title_gap": 0.90,            // silence after a title line
        "input_device": null,
        "threads": cpu_threads(),
        "say_as": {},                 // written form -> how it is spoken
    })
}

pub const BRITISH: &[(&str, &str)] = &[
    ("bm_george", "George (male)"), ("bm_daniel", "Daniel (male)"), ("bm_lewis", "Lewis (male)"),
    ("bm_fable", "Fable (male)"), ("bf_emma", "Emma (female)"), ("bf_alice", "Alice (female)"),
    ("bf_isabella", "Isabella (female)"), ("bf_lily", "Lily (female)"),
];
pub const AMERICAN: &[(&str, &str)] = &[
    ("am_michael", "Michael (male)"), ("am_fenrir", "Fenrir (male)"), ("am_puck", "Puck (male)"),
    ("am_adam", "Adam (male)"), ("af_heart", "Heart (female)"), ("af_bella", "Bella (female)"),
    ("af_nicole", "Nicole (female)"), ("af_sarah", "Sarah (female)"),
];
pub const ACCENTS: &[(&str, &str)] = &[("british", "British"), ("american", "American")];

pub fn readers(s: &Settings) -> &'static [(&'static str, &'static str)] {
    if s.accent() == "american" { AMERICAN } else { BRITISH }
}
pub fn default_reader(accent: &str) -> &'static str {
    if accent == "american" { "am_michael" } else { "bm_george" }
}
pub fn reader_name(id: &str) -> String {
    BRITISH.iter().chain(AMERICAN).find(|(k, _)| *k == id).map(|(_, n)| n.to_string()).unwrap_or_else(|| id.to_string())
}

/// Settings as a JSON object with typed accessors.
#[derive(Clone, Debug)]
pub struct Settings(pub Map<String, Value>);

impl Settings {
    pub fn str(&self, k: &str) -> String {
        match self.0.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => defaults()[k].as_str().unwrap_or("").to_string(),
        }
    }
    pub fn f(&self, k: &str) -> f64 {
        let d = defaults();
        let fallback = d[k].as_f64().or_else(|| d[k].as_str().and_then(|s| s.parse().ok())).unwrap_or(0.0);
        let v = match self.0.get(k) {
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(s)) => s.trim().parse().ok(),
            _ => None,
        };
        v.filter(|v: &f64| v.is_finite()).unwrap_or(fallback) // a damaged value never turns into 0
    }
    pub fn accent(&self) -> String { self.str("accent") }
    pub fn threads(&self) -> usize { (self.f("threads") as usize).max(1) }
    pub fn loudness(&self) -> f32 { (self.f("loudness") as f32).clamp(-30.0, -10.0) }
    pub fn say_as(&self) -> Vec<(String, String)> {
        match self.0.get("say_as") {
            Some(Value::Object(m)) => m.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect(),
            _ => vec![],
        }
    }
    pub fn input_device(&self) -> Option<String> {
        match self.0.get("input_device") {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        }
    }
    pub fn with(&self, k: &str, v: Value) -> Settings {
        let mut m = self.0.clone();
        m.insert(k.into(), v);
        Settings(m)
    }
    pub fn to_json(&self) -> Value { Value::Object(self.0.clone()) }
}

static LOCK: Mutex<()> = Mutex::new(());

pub fn load() -> Settings {
    ensure_dirs();
    let mut m = defaults().as_object().unwrap().clone();
    if let Ok(t) = std::fs::read_to_string(settings_file()) {
        if let Ok(Value::Object(saved)) = serde_json::from_str::<Value>(&t) {
            for (k, v) in saved {
                m.insert(k, v);
            }
        }
    }
    Settings(m)
}

pub fn save(changes: &Map<String, Value>) -> Settings {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load();
    let d = defaults();
    for (k, v) in changes {
        if d.get(k).is_some() {
            s.0.insert(k.clone(), v.clone());
        }
    }
    let bv = s.str("base_voice");
    if bv != "auto" && !readers(&s).iter().any(|(k, _)| *k == bv) {
        s.0.insert("base_voice".into(), json!("auto")); // accent changed: pick a matching reader again
    }
    // write then swap, so a reader never sees a half-written file (it would fall back to defaults)
    let tmp = settings_file().with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_string_pretty(&s.to_json()).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, settings_file());
    }
    s
}
