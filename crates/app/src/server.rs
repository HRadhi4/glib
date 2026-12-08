//! The local connection behind the Glib window (127.0.0.1 only). Nothing here talks to the internet
//! except the voice-engine downloads.

use crate::{jobs, recorder};
use glib_core::{audio, config, engines, master, models, pipeline, store, vc};
use serde_json::{json, Map, Value};
use std::sync::Mutex;
use tiny_http::{Header, Method, Request, Response};

pub struct Seen {
    pub t: f64,
    pub ever: bool,
    pub bye: f64,
}
pub static SEEN: Mutex<Seen> = Mutex::new(Seen { t: 0.0, ever: false, bye: 0.0 });
static EXPORTS: Mutex<Option<Map<String, Value>>> = Mutex::new(None);

const INDEX: &str = include_str!("../ui/index.html");
const ASSETS: &[(&str, &[u8])] = &[
    ("favicon.ico", include_bytes!("../ui/assets/favicon.ico")),
    ("glib-icon-color.png", include_bytes!("../ui/assets/glib-icon-color.png")),
    ("glib-icon-white.png", include_bytes!("../ui/assets/glib-icon-white.png")),
    ("glib-logo-color.png", include_bytes!("../ui/assets/glib-logo-color.png")),
    ("glib-logo-color-dark.png", include_bytes!("../ui/assets/glib-logo-color-dark.png")),
];

pub fn now() -> f64 {
    store::now_s()
}

type Out = Result<Reply, (u16, String)>;

pub enum Reply {
    Json(Value),
    Bytes(Vec<u8>, &'static str, Option<String>), // body, content type, download name
}

fn bad(code: u16, msg: impl Into<String>) -> (u16, String) {
    (code, msg.into())
}

fn ok() -> Out {
    Ok(Reply::Json(json!({"ok": true})))
}

pub fn serve(server: tiny_http::Server) {
    for req in server.incoming_requests() {
        std::thread::spawn(move || handle(req));
    }
}

fn handle(mut req: Request) {
    let method = req.method().clone();
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let path = path.to_string();
    let ctype = req.headers().iter().find(|h| h.field.equiv("Content-Type")).map(|h| h.value.to_string()).unwrap_or_default();
    let mut body = vec![];
    let _ = req.as_reader().read_to_end(&mut body);
    if path.starts_with("/api/") && path != "/api/bye" {
        let mut s = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        s.t = now();
        s.ever = true;
        s.bye = 0.0;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| route(&method, &path, query, &ctype, body)))
        .unwrap_or_else(|p| Err(bad(500, jobs::panic_text(&p))));
    let nocache = Header::from_bytes("Cache-Control", "no-store").unwrap();
    let resp = match result {
        Ok(Reply::Json(v)) => Response::from_string(v.to_string()).with_header(Header::from_bytes("Content-Type", "application/json").unwrap()).with_header(nocache),
        Ok(Reply::Bytes(b, ct, name)) => {
            let mut r = Response::from_data(b).with_header(Header::from_bytes("Content-Type", ct).unwrap()).with_header(nocache);
            if let Some(n) = name {
                r = r.with_header(Header::from_bytes("Content-Disposition", format!("attachment; filename=\"{n}\"")).unwrap());
            }
            r
        }
        Err((code, msg)) => {
            if code >= 500 {
                crate::log(&format!("{method} {path}: {msg}"));
            }
            Response::from_string(json!({"detail": jobs::plain(&msg)}).to_string()).with_status_code(code)
                .with_header(Header::from_bytes("Content-Type", "application/json").unwrap())
        }
    };
    let _ = req.respond(resp);
}

fn parse(body: &[u8]) -> Map<String, Value> {
    serde_json::from_slice::<Value>(body).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

fn param<'a>(query: &'a str, k: &str) -> &'a str {
    query.split('&').find_map(|kv| kv.split_once('=').filter(|(a, _)| *a == k).map(|(_, b)| b)).unwrap_or("")
}

fn need(pid: &str, idx: Option<usize>) -> Result<Value, (u16, String)> {
    let p = store::load(pid).map_err(|_| bad(404, "That script could not be found."))?;
    if let Some(i) = idx {
        if i >= p["lines"].as_array().map(|l| l.len()).unwrap_or(0) {
            return Err(bad(404, "That line does not exist."));
        }
    }
    Ok(p)
}

fn file(path: &std::path::Path, ct: &'static str, name: Option<String>) -> Out {
    std::fs::read(path).map(|b| Reply::Bytes(b, ct, name)).map_err(|_| bad(404, "Not found."))
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn route(method: &Method, path: &str, query: &str, ctype: &str, body: Vec<u8>) -> Out {
    let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
    let s = config::load();
    match (method, seg.as_slice()) {
        (Method::Get, [""]) => Ok(Reply::Bytes(INDEX.as_bytes().to_vec(), "text/html; charset=utf-8", None)),
        (Method::Get, ["assets", name]) => ASSETS.iter().find(|a| a.0 == *name)
            .map(|a| Reply::Bytes(a.1.to_vec(), if name.ends_with(".ico") { "image/x-icon" } else { "image/png" }, None))
            .ok_or(bad(404, "Not found.")),
        (Method::Get, ["api", "hello"]) => Ok(Reply::Json(json!({"app": "glib", "version": env!("CARGO_PKG_VERSION")}))),
        (Method::Post, ["api", "bye"]) => {
            SEEN.lock().unwrap_or_else(|e| e.into_inner()).bye = now();
            ok()
        }
        (Method::Get, ["api", "state"]) => Ok(Reply::Json(state(&s, param(query, "pid")))),
        (Method::Post, ["api", "settings"]) => Ok(Reply::Json(config::save(&parse(&body)).to_json())),
        (Method::Get, ["api", "devices"]) => Ok(Reply::Json(recorder::devices())),
        (Method::Post, ["api", "engines", "download"]) => {
            models::download_in_background();
            ok()
        }
        (Method::Post, ["api", "projects"]) => {
            let b = parse(&body);
            let script = b.get("script").and_then(|v| v.as_str()).unwrap_or("");
            if script.trim().is_empty() {
                return Err(bad(400, "Paste the script first."));
            }
            let title = b.get("title").and_then(|v| v.as_str()).unwrap_or("Untitled");
            store::create(title, script).map(Reply::Json).map_err(|e| bad(500, e.to_string()))
        }
        (Method::Delete, ["api", "projects", pid]) => {
            need(pid, None)?;
            let _ = store::delete(pid);
            ok()
        }
        (Method::Put, ["api", "projects", pid, "lines", idx]) => {
            let i = idx.parse().map_err(|_| bad(404, "That line does not exist."))?;
            edit_line(pid, i, parse(&body))
        }
        (Method::Post, ["api", "record", "start"]) => {
            let target = parse(&body).get("target").cloned().unwrap_or(Value::Null);
            recorder::start(target, s.input_device()).map_err(|e| bad(500, format!(
                "The microphone could not be started. Check that one is plugged in and allowed in Windows sound settings. ({e})")))?;
            ok()
        }
        (Method::Post, ["api", "record", "stop"]) => {
            let (x, target) = recorder::stop().map_err(|e| bad(400, e))?;
            if parse(&body).get("discard").and_then(|v| v.as_bool()).unwrap_or(false) || target.is_null() {
                return ok();
            }
            if target["voice"].as_bool().unwrap_or(false) {
                return add_voice(x, &s);
            }
            let pid = target["pid"].as_str().unwrap_or("").to_string();
            let idx = target["idx"].as_u64().unwrap_or(u64::MAX) as usize;
            need(&pid, Some(idx))?;
            take_in(&pid, idx, x)
        }
        (Method::Post, ["api", "projects", pid, "lines", idx, "upload"]) => {
            let i = idx.parse().map_err(|_| bad(404, "That line does not exist."))?;
            need(pid, Some(i))?;
            take_in(pid, i, decode(ctype, body)?)
        }
        (Method::Post, ["api", "projects", pid, "lines", idx, "rebuild"]) => {
            let i: usize = idx.parse().map_err(|_| bad(404, "That line does not exist."))?;
            need(pid, Some(i))?;
            rebuild_ready(&s)?;
            queue_rebuild(pid, i, format!("Rebuilding line {}", i + 1));
            ok()
        }
        (Method::Post, ["api", "projects", pid, "rebuild"]) => {
            let p = need(pid, None)?;
            rebuild_ready(&s)?;
            let b = parse(&body);
            let only_missing = b.get("only_missing").and_then(|v| v.as_bool()).unwrap_or(true);
            let only_flagged = b.get("only_flagged").and_then(|v| v.as_bool()).unwrap_or(false);
            let mut n = 0;
            for (i, l) in p["lines"].as_array().cloned().unwrap_or_default().iter().enumerate() {
                let mut needs = !only_missing || !l["has"]["rebuilt"].as_bool().unwrap_or(false);
                if only_flagged {
                    needs = needs && l["review"]["state"] != "good";
                }
                if needs {
                    queue_rebuild(pid, i, format!("Rebuilding line {}", i + 1));
                    n += 1;
                }
            }
            Ok(Reply::Json(json!({"queued": n})))
        }
        (Method::Post, ["api", "projects", pid, "autoread"]) => {
            // the whole audio from the script alone, in the person's voice, with no recording
            let p = need(pid, None)?;
            rebuild_ready(&s)?;
            if let Some(a) = parse(&body).get("accent").and_then(|v| v.as_str()) {
                if config::ACCENTS.iter().any(|(k, _)| *k == a) {
                    config::save(&obj(json!({"accent": a})));
                }
            }
            let n = p["lines"].as_array().map(|l| l.len()).unwrap_or(0);
            for i in 0..n {
                let _ = store::update_line(pid, i, obj(json!({"choice": "rebuilt"})));
                queue_rebuild(pid, i, format!("Reading line {} of {n}", i + 1));
            }
            jobs::forget(&format!("export:{pid}"));
            queue_export(pid, "Making the audio file"); // runs after the lines: jobs run in order
            Ok(Reply::Json(json!({"queued": n})))
        }
        (Method::Get, ["api", "projects", pid, "lines", idx, wav]) => {
            let i: usize = idx.parse().map_err(|_| bad(404, "Not found."))?;
            let kind = wav.strip_suffix(".wav").filter(|k| ["raw", "polished", "rebuilt"].contains(k)).ok_or(bad(404, "Not found."))?;
            file(&store::wav(pid, i, kind), "audio/wav", None)
        }
        (Method::Post, ["api", "projects", pid, "export"]) => {
            need(pid, None)?;
            queue_export(pid, "Exporting the audio");
            ok()
        }
        (Method::Get, ["api", "projects", pid, "export.wav"]) => {
            let e = EXPORTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(*pid).cloned()).ok_or(bad(404, "Not found."))?;
            file(std::path::Path::new(e["file"].as_str().unwrap_or("")), "audio/wav", e["name"].as_str().map(String::from))
        }
        (Method::Post, ["api", "open"]) => {
            let b = parse(&body);
            let target = match b.get("pid").and_then(|v| v.as_str()) {
                Some(pid) if !pid.is_empty() => store::folder(pid),
                _ => config::data_dir(),
            };
            open_folder(&target);
            Ok(Reply::Json(json!({"folder": target.to_string_lossy()})))
        }
        (Method::Post, ["api", "voice", "upload"]) => add_voice(decode(ctype, body)?, &s),
        (Method::Post, ["api", "voice", "learn"]) => {
            rebuild_ready(&s)?;
            jobs::submit("voice", "Studying your voice", Box::new(|note| vc::learn(&config::load(), note)));
            ok()
        }
        (Method::Delete, ["api", "voice", name]) => {
            let f = config::voice_dir().join(sanitize(name));
            if f.exists() && name.starts_with("sample_") {
                let _ = std::fs::remove_file(&f);
                let mut q = quality();
                q.remove(*name);
                save_quality(&q);
            }
            ok()
        }
        (Method::Get, ["api", "voice", name]) => file(&config::voice_dir().join(sanitize(name)), "audio/wav", None),
        (Method::Post, ["api", "jobs", "clear"]) => {
            jobs::clear_errors();
            ok()
        }
        _ => Err(bad(404, "Not found.")),
    }
}

fn sanitize(name: &str) -> String {
    std::path::Path::new(name).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn state(s: &config::Settings, pid: &str) -> Value {
    let pairs = |v: &[(&str, &str)]| Value::Object(v.iter().map(|(k, n)| (k.to_string(), json!(n))).collect());
    let q = quality();
    let samples: Vec<Value> = vc::voice_files().iter().map(|p| {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        json!({"name": name, "seconds": audio::wav_seconds(p).round(), "check": q.get(&name).cloned().unwrap_or(Value::Null)})
    }).collect();
    let mut out = json!({
        "version": env!("CARGO_PKG_VERSION"), "settings": s.to_json(), "voices": pairs(config::readers(s)), "accents": pairs(config::ACCENTS),
        "choices": {
            "loudness": {"-14": "-14 LUFS (YouTube)", "-16": "-16 LUFS (voice-over, room for music)", "-19": "-19 LUFS (quiet, broadcast-style)"},
            "denoise": {"off": "Off", "gentle": "Gentle", "normal": "Normal", "strong": "Strong"},
        },
        "engines": models::status(s),
        "voice": {"minutes": (vc::voice_minutes() as f64 * 100.0).round() / 100.0, "reader": reader_note(s), "engine": vc::engine_for(s),
                  "match_minutes": vc::MATCH_MINUTES, "samples": samples},
        "recorder": recorder::status(), "projects": store::listing(), "jobs": jobs::list(),
        "exports": EXPORTS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default(),
    });
    if !pid.is_empty() {
        out["project"] = match store::load(pid) {
            Ok(mut p) => {
                if let Some(lines) = p["lines"].as_array_mut() {
                    for l in lines {
                        let k = pipeline::pick(l);
                        l["pick"] = json!(k);
                    }
                }
                p
            }
            Err(_) => Value::Null,
        };
    }
    out
}

fn reader_note(s: &config::Settings) -> Value {
    let accent = s.accent();
    let f = config::voice_dir().join(format!("reader_match_{accent}.json"));
    let Some(d) = std::fs::read_to_string(f).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { return Value::Null };
    let name = config::reader_name(d["voice"].as_str().unwrap_or(""));
    let acc = config::ACCENTS.iter().find(|(k, _)| *k == accent).map(|a| a.1).unwrap_or("");
    json!({"voice": name, "pitch": d["your_pitch_hz"], "accent": acc})
}

fn edit_line(pid: &str, idx: usize, b: Map<String, Value>) -> Out {
    need(pid, Some(idx))?;
    let mut changes = Map::new();
    let text = b.get("text").and_then(|v| v.as_str()).map(str::trim).filter(|t| !t.is_empty());
    if let Some(t) = text {
        changes.insert("text".into(), json!(t));
        changes.insert("review".into(), Value::Null);
        changes.insert("check".into(), Value::Null);
        for k in ["polished", "rebuilt"] {
            let _ = std::fs::remove_file(store::wav(pid, idx, k));
        }
    }
    if let Some(c) = b.get("choice") {
        let c = c.as_str().filter(|c| ["raw", "polished", "rebuilt"].contains(c));
        changes.insert("choice".into(), json!(c));
    }
    let p = store::update_line(pid, idx, changes).map_err(|e| bad(500, e.to_string()))?;
    if text.is_some() && store::wav(pid, idx, "raw").exists() {
        queue_polish(pid, idx);
    }
    Ok(Reply::Json(p))
}

fn take_in(pid: &str, idx: usize, x: Vec<f32>) -> Out {
    if (x.len() as f32) < config::SR as f32 * 0.3 {
        return Err(bad(400, "That recording was too short. Hold on a little longer before stopping."));
    }
    audio::write(&store::wav(pid, idx, "raw"), &x, config::SR, 24).map_err(|e| bad(500, e))?;
    let _ = std::fs::remove_file(store::wav(pid, idx, "polished"));
    let _ = store::update_line(pid, idx, obj(json!({"review": null, "choice": null})));
    queue_polish(pid, idx);
    ok()
}

fn queue_polish(pid: &str, idx: usize) {
    let p = pid.to_string();
    jobs::submit(&format!("polish:{pid}:{idx}"), &format!("Checking line {}", idx + 1),
                 Box::new(move |note| pipeline::polish(&p, idx, note).map(|_| ())));
}

fn queue_rebuild(pid: &str, idx: usize, label: String) {
    let p = pid.to_string();
    jobs::submit(&format!("rebuild:{pid}:{idx}"), &label, Box::new(move |note| pipeline::rebuild(&p, idx, note).map(|_| ())));
}

fn queue_export(pid: &str, label: &str) {
    let p = pid.to_string();
    jobs::submit(&format!("export:{pid}"), label, Box::new(move |note| {
        note("Joining the lines");
        let r = pipeline::export(&p, note)?;
        EXPORTS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Map::new).insert(p.clone(), r);
        Ok(())
    }));
}

fn rebuild_ready(s: &config::Settings) -> Result<(), (u16, String)> {
    if !models::status(s)["rebuild_ready"].as_bool().unwrap_or(false) {
        return Err(bad(400, "The voice engines are not downloaded yet. Press Download on the top bar."));
    }
    if vc::voice_files().is_empty() {
        return Err(bad(400, "Rebuild needs to know your voice. Record a sample in the My Voice tab first."));
    }
    Ok(())
}

/// The sound file inside an upload form, decoded to Glib's 48 kHz.
fn decode(ctype: &str, body: Vec<u8>) -> Result<Vec<f32>, (u16, String)> {
    let unreadable = || bad(400, "That file could not be read. Use a WAV, MP3, FLAC or OGG sound file.");
    let (bytes, name) = match ctype.split("boundary=").nth(1) {
        Some(b) => {
            let b = b.split(';').next().unwrap_or("").trim().trim_matches('"');
            let delim = format!("--{b}").into_bytes();
            let find = |hay: &[u8], pat: &[u8], from: usize| hay.get(from..).and_then(|h| h.windows(pat.len()).position(|w| w == pat)).map(|p| p + from);
            let mut at = find(&body, &delim, 0).ok_or_else(unreadable)?;
            let mut got = None;
            while let Some(next) = find(&body, &delim, at + delim.len()) {
                let part = &body[at + delim.len()..next];
                if let Some(h) = find(part, b"\r\n\r\n", 0) {
                    let head = String::from_utf8_lossy(&part[..h]).to_string();
                    if head.contains("name=\"file\"") {
                        let data = &part[h + 4..part.len().saturating_sub(2)];
                        let fname = head.split("filename=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or("audio.wav").to_string();
                        got = Some((data.to_vec(), fname));
                        break;
                    }
                }
                at = next;
            }
            got.ok_or_else(unreadable)?
        }
        None => (body, "audio.wav".to_string()),
    };
    let ext = std::path::Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase());
    let (x, sr) = audio::decode_bytes(bytes, ext.as_deref()).map_err(|_| unreadable())?;
    Ok(glib_core::dsp::resample(&x, sr, config::SR))
}

fn quality() -> Map<String, Value> {
    std::fs::read_to_string(config::voice_dir().join("quality.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_quality(q: &Map<String, Value>) {
    let _ = std::fs::write(config::voice_dir().join("quality.json"), serde_json::to_string_pretty(q).unwrap_or_default());
}

fn add_voice(x: Vec<f32>, s: &config::Settings) -> Out {
    let sr = config::SR;
    if (x.len() as f32) < sr as f32 * 5.0 {
        return Err(bad(400, "That sample was too short. Read for at least 20 seconds."));
    }
    config::ensure_dirs();
    let n = 1 + vc::voice_files().iter().filter_map(|p| p.file_stem()?.to_str()?.split('_').nth(1)?.parse::<u32>().ok()).max().unwrap_or(0);
    let check = master::check_sample(&x, sr);
    // keep the voice natural for the converter: no compression or tone changes, only rumble and gentle noise removal
    let x = master::rumble_filter(&x, sr);
    let level = if s.str("denoise") == "off" { "off" } else { "gentle" };
    let x = engines::denoise(&x, sr, level, s.threads()).unwrap_or(x);
    let peak = x.iter().fold(0f32, |m, v| m.max(v.abs())).max(1e-6);
    let x: Vec<f32> = x.iter().map(|v| v * 0.89 / peak).collect();
    let name = format!("sample_{n:02}.wav");
    audio::write(&config::voice_dir().join(&name), &x, sr, 24).map_err(|e| bad(500, e))?;
    let mut q = quality();
    q.insert(name, check.clone());
    save_quality(&q);
    Ok(Reply::Json(json!({"ok": true, "minutes": (vc::voice_minutes() as f64 * 100.0).round() / 100.0, "check": check})))
}

fn open_folder(p: &std::path::Path) {
    let cmd = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(cmd).arg(p).spawn();
}
