//! Projects on disk: one folder per script holding project.json and the line recordings.
//! Same layout as the earlier Glib.

use crate::config;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static LOCK: Mutex<()> = Mutex::new(());

pub const KINDS: [&str; 3] = ["raw", "polished", "rebuilt"];

pub fn now_s() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// One recording line per sentence. Lines starting with # are titles.
pub fn split_script(script: &str) -> Vec<(String, bool)> {
    static ABBR: OnceLock<Regex> = OnceLock::new();
    static END: OnceLock<Regex> = OnceLock::new();
    let abbr = ABBR.get_or_init(|| Regex::new(r"\b(Dr|Mr|Mrs|Ms|Prof|St|vs|No|approx|e\.g|i\.e|Fig|etc)\.").unwrap());
    // sentence end: . ! ? optionally followed by a closing quote/bracket, then space, then a capital/number/quote
    let end = END.get_or_init(|| Regex::new(r#"([.!?]["')\]”]?)\s+(["“(]?[A-Z0-9])"#).unwrap());
    let mut out = vec![];
    for para in script.replace('\r', "").split('\n') {
        let para = para.trim();
        if para.is_empty() {
            continue;
        }
        if para.starts_with('#') {
            out.push((para.trim_start_matches(|c| c == '#' || c == ' ').trim().to_string(), true));
            continue;
        }
        let safe = abbr.replace_all(para, "${1}\u{2024}");
        let marked = end.replace_all(&safe, "${1}\u{0}${2}");
        for s in marked.split('\u{0}') {
            let s = s.trim();
            if !s.is_empty() {
                out.push((s.replace('\u{2024}', "."), false));
            }
        }
    }
    out
}

pub fn folder(pid: &str) -> PathBuf {
    config::projects_dir().join(safe_id(pid))
}
fn safe_id(pid: &str) -> String {
    pid.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect()
}
fn file(pid: &str) -> PathBuf {
    folder(pid).join("project.json")
}
pub fn wav(pid: &str, idx: usize, kind: &str) -> PathBuf {
    folder(pid).join(format!("line_{:03}_{}.wav", idx + 1, kind))
}

fn timestamp() -> String {
    // YYYYMMDD-HHMMSS in UTC (only used to make folder names unique)
    let t = now_s() as i64;
    let (days, secs) = (t.div_euclid(86400), t.rem_euclid(86400));
    let (y, m, d) = civil(days);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", secs / 3600, secs % 3600 / 60, secs % 60)
}
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

pub fn create(title: &str, script: &str) -> std::io::Result<Value> {
    config::ensure_dirs();
    let title = if title.trim().is_empty() { "Untitled".to_string() } else { title.trim().to_string() };
    let slug: String = Regex::new(r"[^a-z0-9]+").unwrap().replace_all(&title.to_lowercase(), "-").trim_matches('-').chars().take(40).collect();
    let mut pid = format!("{}-{}", if slug.is_empty() { "script" } else { &slug }, timestamp());
    let mut n = 2;
    while folder(&pid).exists() {
        pid = format!("{}-{}-{n}", if slug.is_empty() { "script" } else { &slug }, timestamp());
        n += 1;
    }
    std::fs::create_dir_all(folder(&pid))?;
    let lines: Vec<Value> = split_script(script)
        .into_iter()
        .map(|(t, title)| json!({"text": t, "title": title, "review": null, "check": null, "choice": null, "stamp": 0}))
        .collect();
    let p = json!({"id": pid, "title": title, "created": now_s(), "lines": lines});
    save(&p)?;
    load(&pid)
}

pub fn load(pid: &str) -> std::io::Result<Value> {
    let text = {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::read_to_string(file(pid))?
    };
    let mut p: Value = serde_json::from_str(&text).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let id = p["id"].as_str().unwrap_or(pid).to_string();
    if let Some(lines) = p["lines"].as_array_mut() {
        for (i, l) in lines.iter_mut().enumerate() {
            let has: Map<String, Value> = KINDS.iter().map(|k| (k.to_string(), json!(wav(&id, i, k).exists()))).collect();
            l["has"] = Value::Object(has);
        }
    }
    Ok(p)
}

pub fn save(p: &Value) -> std::io::Result<()> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut clean = p.clone();
    if let Some(lines) = clean["lines"].as_array_mut() {
        for l in lines.iter_mut() {
            if let Some(o) = l.as_object_mut() {
                o.remove("has");
                o.remove("pick");
            }
        }
    }
    let id = p["id"].as_str().unwrap_or_default().to_string();
    let tmp = file(&id).with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&clean).unwrap())?;
    std::fs::rename(&tmp, file(&id)) // atomic: a crash never leaves a half-written project
}

static UPDATE: Mutex<()> = Mutex::new(());

pub fn update_line(pid: &str, idx: usize, changes: Map<String, Value>) -> std::io::Result<Value> {
    let _g = UPDATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut p = load(pid)?;
    if let Some(l) = p["lines"].get_mut(idx).and_then(|l| l.as_object_mut()) {
        for (k, v) in changes {
            l.insert(k, v);
        }
        l.insert("stamp".into(), json!((now_s() * 1000.0) as i64));
    }
    save(&p)?;
    load(pid)
}

pub fn listing() -> Vec<Value> {
    config::ensure_dirs();
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(config::projects_dir()) {
        for e in rd.flatten() {
            let f = e.path().join("project.json");
            if let Ok(t) = std::fs::read_to_string(&f) {
                if let Ok(p) = serde_json::from_str::<Value>(&t) {
                    out.push(json!({"id": p["id"], "title": p["title"], "created": p["created"],
                                    "lines": p["lines"].as_array().map(|a| a.len()).unwrap_or(0)}));
                }
            }
        }
    }
    out.sort_by(|a, b| b["created"].as_f64().partial_cmp(&a["created"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
    out
}

pub fn delete(pid: &str) -> std::io::Result<()> {
    std::fs::remove_dir_all(folder(pid))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splits_sentences_and_titles() {
        let l = split_script("# Intro\nDr. Ali checks the engine. The rate is 90. Is it fast? Yes, e.g. above 60.\n\nAdd 2.5 mL now.");
        let t: Vec<&str> = l.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(t, vec!["Intro", "Dr. Ali checks the engine.", "The rate is 90.", "Is it fast?", "Yes, e.g. above 60.", "Add 2.5 mL now."]);
        assert!(l[0].1 && !l[1].1);
    }
}
