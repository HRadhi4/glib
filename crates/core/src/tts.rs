//! The reader: a natural British or American voice (Kokoro v1.0) reading the script.
//! Rebuild then gives that reading the person's own voice.

use crate::{align::apply_say_as, audio::Result, config, engines, g2p, models};
use regex::Regex;
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Mutex, OnceLock};

pub const SR: u32 = 24000;
const MAX_PH: usize = 510;

const UNITS: &[(&str, &str, &str)] = &[
    ("mL", "millilitres", "millilitre"), ("ml", "millilitres", "millilitre"), ("L", "litres", "litre"),
    ("kg", "kilograms", "kilogram"), ("g", "grams", "gram"), ("mg", "milligrams", "milligram"),
    ("km", "kilometres", "kilometre"), ("min", "minutes", "minute"), ("h", "hours", "hour"), ("hr", "hours", "hour"),
    ("day", "days", "day"), ("cm", "centimetres", "centimetre"), ("wk", "weeks", "week"),
];

/// Prepare a script line for reading aloud.
pub fn spoken_text(text: &str, say_as: &[(String, String)], american: bool) -> String {
    static RE: OnceLock<[Regex; 6]> = OnceLock::new();
    let re = RE.get_or_init(|| {
        let mut u: Vec<&str> = UNITS.iter().map(|u| u.0).collect();
        u.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let u = u.join("|");
        [
            Regex::new(&format!(r"/\s*({u})\b")).unwrap(),
            Regex::new(&format!(r"(\d)\s*({u})\b")).unwrap(),
            Regex::new(r"(\d)\s*[-–]\s*(\d)").unwrap(),
            Regex::new(r"([A-Za-z])/([A-Za-z])").unwrap(),
            Regex::new(r"^\s*#+\s*").unwrap(),
            Regex::new(r"\s+").unwrap(),
        ]
    });
    fn unit(k: &str, plural: bool) -> &str { UNITS.iter().find(|u| u.0 == k).map(|u| if plural { u.1 } else { u.2 }).unwrap_or(k) }
    let mut t = apply_say_as(text, say_as);
    t = re[0].replace_all(&t, |c: &regex::Captures| format!(" per {}", unit(&c[1], false))).into_owned();
    t = re[1].replace_all(&t, |c: &regex::Captures| format!("{} {}", &c[1], unit(&c[2], true))).into_owned();
    t = re[2].replace_all(&t, "$1 to $2").into_owned();
    for (a, b) in [("×", " times "), ("≥", " at least "), ("≤", " at most "), ("→", ", then "), ("·", ", "), ("&", " and ")] {
        t = t.replace(a, b);
    }
    t = re[3].replace_all(&t, "$1 or $2").into_owned();
    t = re[4].replace_all(&t, "").into_owned();
    if american {
        t = t.replace("litre", "liter").replace("metre", "meter");
    }
    re[5].replace_all(&t, " ").trim().to_string()
}

// ------------------------------------------------------------------ voices and vocabulary
fn vocab() -> &'static HashMap<char, i64> {
    static V: OnceLock<HashMap<char, i64>> = OnceLock::new();
    V.get_or_init(|| {
        let m: HashMap<String, i64> = serde_json::from_str(include_str!("../assets/kokoro_vocab.json")).unwrap();
        m.into_iter().filter_map(|(k, v)| k.chars().next().map(|c| (c, v))).collect()
    })
}

/// One reader voice: 510 style vectors of 256 numbers (from voices-v1.0.bin, a numpy .npz).
fn voice(id: &str) -> Result<Vec<f32>> {
    static CACHE: Mutex<Option<HashMap<String, Vec<f32>>>> = Mutex::new(None);
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let c = g.get_or_insert_with(HashMap::new);
    if let Some(v) = c.get(id) {
        return Ok(v.clone());
    }
    let f = std::fs::File::open(models::path("reader_voices")).map_err(|e| format!("Reader voices missing: {e}"))?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let mut e = z.by_name(&format!("{id}.npy")).map_err(|_| format!("Unknown reader voice {id}"))?;
    let mut b = vec![];
    e.read_to_end(&mut b).map_err(|e| e.to_string())?;
    let hl = u16::from_le_bytes([b[8], b[9]]) as usize;
    let v: Vec<f32> = b[10 + hl..].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    if v.len() != 510 * 256 {
        return Err(format!("Reader voice {id} looks damaged"));
    }
    c.insert(id.to_string(), v.clone());
    Ok(v)
}

static SESSION: Mutex<Option<ort::session::Session>> = Mutex::new(None);

fn speak_phonemes(ph: &str, voice: &[f32], speed: f32, threads: usize) -> Result<Vec<f32>> {
    let ids: Vec<i64> = ph.chars().filter_map(|c| vocab().get(&c).copied()).take(MAX_PH).collect();
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let style = voice[(ids.len() - 1) * 256..ids.len() * 256].to_vec();
    let mut tokens = vec![0i64];
    tokens.extend(&ids);
    tokens.push(0);
    let mut g = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = Some(engines::session(&models::path("reader"), threads)?);
    }
    let s = g.as_mut().unwrap();
    let n = tokens.len();
    let t = |e: ort::Error| e.to_string();
    let out = s
        .run(ort::inputs![
            "tokens" => ort::value::Tensor::from_array(([1usize, n], tokens)).map_err(t)?,
            "style" => ort::value::Tensor::from_array(([1usize, 256], style)).map_err(t)?,
            "speed" => ort::value::Tensor::from_array(([1usize], vec![speed])).map_err(t)?,
        ])
        .map_err(t)?;
    let (_, a) = out[0].try_extract_tensor::<f32>().map_err(t)?;
    Ok(a.to_vec())
}

/// Split phonemes into pieces the reader can take in one go, at punctuation or spaces.
fn chunks(ph: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for word in ph.split_inclusive(' ') {
        if cur.chars().count() + word.chars().count() > MAX_PH - 10 && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.push_str(word);
        if cur.chars().count() > 300 && word.trim_end().ends_with(['.', '!', '?', ';', ',']) {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

pub struct Reading {
    pub audio: Vec<f32>,
    pub sr: u32,
    /// words whose pronunciation was guessed (worth a listen; fix with "Say it this way")
    pub guessed: Vec<String>,
}

/// The reader saying a script line in the chosen accent and reader voice.
pub fn read_aloud(text: &str, s: &config::Settings, reader: Option<&str>) -> Result<Reading> {
    let accent = s.accent();
    let american = accent == "american";
    let id = reader.map(String::from).unwrap_or_else(|| {
        let v = s.str("base_voice");
        if config::readers(s).iter().any(|r| r.0 == v) { v } else { config::default_reader(&accent).to_string() }
    });
    let v = voice(&id)?;
    let words = spoken_text(text, &s.say_as(), american);
    let (ph, guessed) = g2p::phonemize(&words, !american);
    let speed = s.f("speed").clamp(0.5, 2.0) as f32;
    let mut pieces = vec![];
    for c in chunks(&ph) {
        pieces.push(speak_phonemes(&c, &v, speed, s.threads())?);
    }
    let refs: Vec<&[f32]> = pieces.iter().map(|p| p.as_slice()).collect();
    Ok(Reading { audio: crate::audio::join(&refs, SR, 0.01), sr: SR, guessed })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn units_and_ranges_are_spoken() {
        let t = spoken_text("Add 10 mL/kg over 1–2 h & stir", &[], false);
        assert_eq!(t, "Add 10 millilitres per kilogram over 1 to 2 hours and stir");
        assert!(spoken_text("5 L", &[], true).contains("liters"));
    }
}
