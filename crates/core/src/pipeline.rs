//! The ways Glib improves a line - Polish (the real take, tidied) and Rebuild (read again in the
//! person's voice) - and Export (all lines joined at one loudness).

use crate::{align, audio::{self, Result}, config::{self, Settings}, dsp, engines, master, store, tts, vc};
use serde_json::{json, Map, Value};

pub const SR: u32 = 48000;
const FLAT_BELOW: f32 = 2.0; // semitones of pitch spread; under this the delivery sounds flat

pub type Note<'a> = &'a dyn Fn(&str);

/// One decimal place, for the numbers shown to the person.
fn r1(v: f32) -> f64 {
    (v as f64 * 10.0).round() / 10.0
}

fn io<T>(r: std::io::Result<T>) -> Result<T> {
    r.map_err(|e| e.to_string())
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn merge(spans: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut s = spans.to_vec();
    s.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f32, f32)> = vec![];
    for (a, b) in s {
        match out.last_mut() {
            Some(l) if a <= l.1 + 0.03 => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

fn modified(p: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// True if the line was re-recorded or its text changed while it was being worked on; the
/// result is then out of date and is thrown away (a newer job for the line is already queued).
fn changed(pid: &str, idx: usize, text: &str, raw_time: Option<Option<std::time::SystemTime>>) -> bool {
    let now = store::load(pid).ok().and_then(|p| p["lines"][idx]["text"].as_str().map(String::from));
    now.as_deref() != Some(text) || raw_time.map(|t| t != modified(&store::wav(pid, idx, "raw"))).unwrap_or(false)
}

fn hear(y: &[f32], text: &str, s: &Settings) -> Result<align::Review> {
    Ok(align::review(text, &engines::listen(y, SR, s)?, &s.say_as()))
}

/// Remove one slip (roughly a..b seconds), keeping the cut only if a second listen confirms the line
/// is closer to the script afterwards. Tries a few nearby cut points.
fn safe_cut(x: &[f32], a: f32, b: f32, text: &str, s: &Settings, now: f64) -> Result<Option<(f64, Vec<f32>, align::Review)>> {
    let dur = x.len() as f32 / SR as f32;
    let want = b - a;
    let spots = audio::quiet_spots(x, a - 0.22, b + 0.22, SR);
    let mut starts: Vec<f32> = std::iter::once(a).chain(spots.iter().copied().filter(|t| (t - a).abs() <= 0.22).take(4)).collect();
    let mut ends: Vec<f32> = std::iter::once(b).chain(spots.iter().copied().filter(|t| (t - b).abs() <= 0.22).take(4)).collect();
    if a < 0.15 {
        starts = vec![0.0];
    }
    if b > dur - 0.10 {
        ends = vec![dur];
    }
    let mut cands: Vec<(f32, f32)> = vec![];
    for p in &starts {
        for q in &ends {
            let c = ((p * 1000.0).round() / 1000.0, (q * 1000.0).round() / 1000.0);
            if q - p >= 0.5 * want && q - p <= 1.6 * want + 0.12 && !cands.contains(&c) {
                cands.push(c);
            }
        }
    }
    cands.sort_by(|c, d| ((c.0 - a).abs() + (c.1 - b).abs()).total_cmp(&((d.0 - a).abs() + (d.1 - b).abs())));
    cands.truncate(7);
    let mut best: Option<(f64, Vec<f32>, align::Review)> = None;
    for (p, q) in cands {
        let y = audio::remove(x, p.max(0.0), q.min(dur), SR);
        let rv = hear(&y, text, s)?;
        let sc = rv.score();
        if sc < now && best.as_ref().map(|b| sc < b.0).unwrap_or(true) {
            best = Some((sc, y, rv));
            if sc <= now - 2.0 {
                break;
            }
        }
    }
    Ok(best)
}

/// Cut the slips the listener found, then listen again: a quick repeat often hides behind another.
fn clean_up(mut y: Vec<f32>, mut current: align::Review, rounds: usize, text: &str, s: &Settings, removed: &mut (usize, usize)) -> Result<(Vec<f32>, align::Review)> {
    for _ in 0..rounds {
        let spans = merge(&current.cuts);
        if spans.is_empty() {
            break;
        }
        for (a, b) in spans.into_iter().rev() {
            if let Some((_, ny, rv)) = safe_cut(&y, a, b, text, s, current.score())? {
                removed.0 += current.fillers_cut.saturating_sub(rv.fillers_cut);
                removed.1 += current.repeats_cut.saturating_sub(rv.repeats_cut);
                y = ny;
                current = rv;
            }
        }
        let again = hear(&y, text, s)?;
        let stop = again.score() >= current.score() && again.cuts.is_empty();
        current = again;
        if stop {
            break;
        }
    }
    Ok((y, current))
}

/// Polish: the real take, cleaned of noise, fillers, repeats and long pauses, then finished.
pub fn polish(pid: &str, idx: usize, note: Note) -> Result<Value> {
    let s = config::load();
    let p = io(store::load(pid))?;
    let text = p["lines"][idx]["text"].as_str().unwrap_or_default().to_string();
    let raw_time = modified(&store::wav(pid, idx, "raw"));
    let x = master::rumble_filter(&audio::read(&store::wav(pid, idx, "raw"), SR)?, SR);
    note("Removing background noise");
    let x = engines::denoise(&x, SR, &s.str("denoise"), s.threads())?;
    note("Listening to the recording");
    let heard = engines::listen(&x, SR, &s)?;
    if heard.is_empty() {
        let review = json!({"heard": "", "view": [], "fillers_cut": 0, "repeats_cut": 0, "slips_removed": 0, "pause_removed": 0,
            "flags": [{"kind": "silent", "text": "No speech was heard. Check the microphone and record again.", "hard": true}],
            "state": "check", "flat": false, "melody": null, "seconds": r1(x.len() as f32 / SR as f32)});
        if changed(pid, idx, &text, Some(raw_time)) {
            return io(store::load(pid));
        }
        return io(store::update_line(pid, idx, obj(json!({"review": review}))));
    }
    let first = align::review(&text, &heard, &s.say_as());
    let mut removed = (0usize, 0usize);
    if !first.cuts.is_empty() {
        note("Removing slips");
    }
    let (y, mut fin) = clean_up(x, first.clone(), 3, &text, &s, &mut removed)?;
    note("Tidying pauses and finishing the sound");
    let (y, pause_removed) = audio::tighten(&y, SR, s.f("max_pause") as f32, s.f("keep_pause") as f32);
    let y = master::finish(&y, SR, s.loudness());
    note("Final listen");
    let mut check = hear(&y, &text, &s)?;
    let mut y = y;
    if !check.cuts.is_empty() {
        (y, check) = clean_up(y, check, 2, &text, &s, &mut removed)?;
    }
    if check.score() <= fin.score() || !check.cuts.is_empty() {
        fin = check;
    }
    audio::fade_edges(&mut y, SR, 8.0);
    if changed(pid, idx, &text, Some(raw_time)) {
        return io(store::load(pid));
    }
    audio::write(&store::wav(pid, idx, "polished"), &y, SR, 24)?;

    let mut flags = serde_json::to_value(&fin.flags).unwrap_or(json!([]));
    if !fin.cuts.is_empty() {
        let left: Vec<String> = fin.view.iter().filter(|v| v["k"] == "cut").map(|v| format!("“{}”", v["t"].as_str().unwrap_or(""))).collect();
        flags.as_array_mut().unwrap().push(json!({"kind": "left", "hard": true,
            "text": format!("A repeated or filler word could not be removed cleanly: {}", left.join(", "))}));
    }
    let hard = flags.as_array().unwrap().iter().any(|f| f["hard"] == true);
    let mel = audio::melody(&y, SR);
    let slips = removed.0 + removed.1;
    let view = if slips == 0 || fin.cuts.is_empty() { &first.view } else { &fin.view };
    let mut review = json!({
        "heard": first.heard, "view": view, "flags": flags,
        "fillers_cut": removed.0, "repeats_cut": removed.1, "slips_removed": slips,
        "pause_removed": r1(pause_removed),
        "melody": mel.as_ref().map(|m| r1(m.spread)),
        "flat": mel.as_ref().map(|m| m.spread < FLAT_BELOW).unwrap_or(false),
        "state": if hard { "check" } else { "good" },
        "seconds": r1(y.len() as f32 / SR as f32),
    });
    review.as_object_mut().unwrap().extend(obj(master::report(&y, SR)));
    io(store::update_line(pid, idx, obj(json!({"review": review}))))
}

/// Rebuild: the reader says the line, the converter gives it the person's voice, then it is finished
/// and checked against the script.
pub fn rebuild(pid: &str, idx: usize, note: Note) -> Result<Value> {
    let s = config::load();
    let p = io(store::load(pid))?;
    let text = p["lines"][idx]["text"].as_str().unwrap_or_default().to_string();
    note("Reading the line");
    let clock = std::time::Instant::now();
    let mut timing = Map::new();
    let mut lap = |k: &str| { timing.insert(k.into(), json!((clock.elapsed().as_secs_f64() * 10.0).round() / 10.0)); };
    let reader = vc::pick_reader(&s);
    lap("reader_pick");
    let r = tts::read_aloud(&text, &s, Some(&reader))?;
    lap("read");
    let engine = vc::engine_for(&s);
    note("Speaking it in your voice");
    let (y, sr2) = vc::convert(&r.audio, r.sr, &s, note)?;
    lap("voice");
    let y = dsp::resample(&y, sr2, SR);
    let (y, _) = audio::tighten(&y, SR, 1.2, 0.6);
    note("Finishing the sound");
    let mut y = master::finish(&y, SR, s.loudness());
    audio::fade_edges(&mut y, SR, 8.0);
    if changed(pid, idx, &text, None) {
        return io(store::load(pid));
    }
    audio::write(&store::wav(pid, idx, "rebuilt"), &y, SR, 24)?;
    note("Checking the result against the script");
    lap("finish");
    let rv = hear(&y, &tts::spoken_text(&text, &[], s.accent() == "american"), &s)?;
    lap("check");
    // a second listen can mishear a perfectly good word, so these are "have a listen" notes, never blockers
    let mut flags: Vec<Value> = rv.flags.iter().filter(|f| matches!(f.kind.as_str(), "wrong" | "missing" | "near")).map(|f| json!({
        "kind": f.kind, "hard": false,
        "text": format!("Have a listen: {}", f.text.replace("Wrong word: said", "the listener heard")
            .replace("Check this word: heard", "the listener heard").replace("script says", "for")),
    })).collect();
    for w in &r.guessed {
        flags.push(json!({"kind": "say", "hard": false,
            "text": format!("Have a listen to “{w}”: Glib worked out how to say it. If it sounds wrong, add it under Say it this way.")}));
    }
    let state = if flags.is_empty() { "good" } else { "listen" };
    let check = json!({"flags": flags, "state": state, "seconds": r1(y.len() as f32 / SR as f32),
                       "engine": engine, "reader": reader, "timing": timing});
    io(store::update_line(pid, idx, obj(json!({"check": check}))))
}

/// Which version of a line goes into the final audio.
pub fn pick(line: &Value) -> Option<&'static str> {
    let has = |k: &str| line["has"][k].as_bool().unwrap_or(false);
    if let Some(c) = line["choice"].as_str() {
        for k in ["polished", "rebuilt", "raw"] {
            if c == k && has(k) {
                return Some(k);
            }
        }
    }
    if has("polished") && line["review"]["state"] == "good" {
        return Some("polished");
    }
    ["rebuilt", "polished", "raw"].into_iter().find(|k| has(k))
}

/// All lines joined with natural gaps, at one loudness, as a 24-bit WAV in the project folder.
pub fn export(pid: &str, note: Note) -> Result<Value> {
    let s = config::load();
    let p = io(store::load(pid))?;
    let lines = p["lines"].as_array().cloned().unwrap_or_default();
    let mut out = vec![0f32; (SR as f32 * 0.25) as usize];
    let mut used = Map::new();
    let mut skipped = vec![];
    let mut any = false;
    for (i, line) in lines.iter().enumerate() {
        let Some(kind) = pick(line) else {
            skipped.push(i + 1);
            continue;
        };
        any = true;
        *used.entry(kind).or_insert(json!(0)) = json!(used.get(kind).and_then(|v| v.as_u64()).unwrap_or(0) + 1);
        let mut clip = audio::read(&store::wav(pid, i, kind), SR)?;
        if kind == "raw" {
            // an untouched take still gets the same sound and loudness as the rest
            clip = master::finish(&master::rumble_filter(&clip, SR), SR, s.loudness());
        }
        out.extend(clip);
        let gap = if line["title"].as_bool().unwrap_or(false) { s.f("title_gap") } else { s.f("line_gap") };
        out.extend(std::iter::repeat_n(0f32, (SR as f64 * gap) as usize));
    }
    if !any {
        return Err("There is nothing to export yet. Record or rebuild at least one line.".into());
    }
    for k in ["polished", "rebuilt", "raw"] {
        used.entry(k).or_insert(json!(0));
    }
    note("Matching the loudness of the whole programme");
    let out = master::limit(&master::normalise(&out, SR, s.loudness()), SR, -1.0);
    let title = p["title"].as_str().unwrap_or("glib");
    let name: String = title.chars().filter(|c| c.is_ascii_alphanumeric() || " _-".contains(*c)).collect();
    let name = if name.trim().is_empty() { "glib".to_string() } else { name.trim().to_string() };
    let path = store::folder(pid).join(format!("{name}.wav"));
    audio::write(&path, &out, SR, 24)?;
    let mut r = json!({"file": path.to_string_lossy(), "name": format!("{name}.wav"),
        "minutes": (out.len() as f64 / SR as f64 / 60.0 * 100.0).round() / 100.0, "used": used, "skipped": skipped});
    r.as_object_mut().unwrap().extend(obj(master::report(&out, SR)));
    Ok(r)
}

/// No recording: the whole script read in the chosen accent (British or American), given the
/// person's voice from their voice samples, and joined into one audio file.
pub fn autoread(pid: &str, accent: Option<&str>, note: Note) -> Result<Value> {
    if let Some(a) = accent.filter(|a| config::ACCENTS.iter().any(|(k, _)| k == a)) {
        let mut c = Map::new();
        c.insert("accent".into(), json!(a));
        config::save(&c);
    }
    if vc::voice_files().is_empty() {
        return Err("Reading without a recording needs to know your voice. Record a sample in the My Voice tab first.".into());
    }
    let n = io(store::load(pid))?["lines"].as_array().map(|l| l.len()).unwrap_or(0);
    for i in 0..n {
        note(&format!("Reading line {} of {n}", i + 1));
        io(store::update_line(pid, i, obj(json!({"choice": "rebuilt"}))))?; // use the read version of every line
        rebuild(pid, i, &|_| {})?;
    }
    note("Joining the lines");
    export(pid, note)
}
