//! Pronunciation: text -> phonemes for the reader, in British or American English.
//!
//! misaki-rs (the reader's own pronunciation dictionary, pure Rust) does most of the work. Words it
//! does not know go through Glib's own fallback, which replaces the GPL eSpeak step:
//!   1. spelling variants in either dialect (encyclopaedia / encyclopedia, manoeuvre / maneuver, -ise / -ize)
//!   2. splitting into known parts (sun + flower + seeds)
//!   3. a small neural letter-to-sound model (g2p_en, Apache-2.0), mapped to the reader's symbols.
//! Every guessed word is reported, so the person can check it and add it to "Say it this way".

use misaki_rs::{fallback::{Fallback, FallbackError}, language::Language, G2P};
use std::sync::{Mutex, OnceLock};

fn plain(british: bool) -> &'static G2P {
    static US: OnceLock<G2P> = OnceLock::new();
    static GB: OnceLock<G2P> = OnceLock::new();
    if british { GB.get_or_init(|| G2P::new(Language::EnglishGB)) } else { US.get_or_init(|| G2P::new(Language::EnglishUS)) }
}

fn known(british: bool, w: &str) -> Option<String> {
    let (ph, _) = plain(british).g2p(w).ok()?;
    let ph = ph.trim().to_string();
    if ph.is_empty() || ph.contains('\u{2753}') { None } else { Some(ph) }
}

/// Spelling variants between British and American and older Greek and Latin spellings.
fn variants(w: &str) -> Vec<String> {
    let pairs: &[(&str, &str)] = &[
        ("aemia", "emia"), ("oea", "ea"), ("ae", "e"), ("oe", "e"), ("isation", "ization"), ("ise", "ize"),
        ("yse", "yze"), ("our", "or"), ("tre", "ter"), ("ogue", "og"),
    ];
    let mut out = vec![];
    for (a, b) in pairs {
        for (x, y) in [(a, b), (b, a)] {
            if w.contains(x) {
                let v = w.replace(x, y);
                if v != w && !out.contains(&v) {
                    out.push(v);
                }
            }
        }
    }
    out
}

/// Known parts that make up the word (two or three pieces, each at least 3 letters), longest first piece.
fn split_known(british: bool, w: &str) -> Option<String> {
    let n = w.len();
    if n < 7 || !w.is_ascii() {
        return None;
    }
    let part = |s: &str| if s.len() >= 3 { known(british, s).or_else(|| known(!british, s)) } else { None };
    for i in (3..=n - 3).rev() {
        if let (Some(a), Some(b)) = (part(&w[..i]), part(&w[i..])) {
            return Some(format!("{a}{b}"));
        }
    }
    for i in (3..=n - 6).rev() {
        if let Some(a) = part(&w[..i]) {
            let rest = &w[i..];
            for j in (3..=rest.len() - 3).rev() {
                if let (Some(b), Some(c)) = (part(&rest[..j]), part(&rest[j..])) {
                    return Some(format!("{a}{b}{c}"));
                }
            }
        }
    }
    None
}

// ------------------------------------------------------------------ neural letter-to-sound (g2p_en)
struct Nn {
    w: Vec<Vec<f32>>,
    phonemes: Vec<String>,
}
const H: usize = 256;

fn nn() -> &'static Nn {
    static N: OnceLock<Nn> = OnceLock::new();
    N.get_or_init(|| {
        let raw = include_bytes!("../assets/g2p_en.bin");
        let f: Vec<f32> = raw.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let sizes = [29 * H, 768 * H, 768 * H, 768, 768, 74 * H, 768 * H, 768 * H, 768, 768, 74 * H, 74];
        let mut w = vec![];
        let mut o = 0;
        for s in sizes {
            w.push(f[o..o + s].to_vec());
            o += s;
        }
        let phonemes = include_str!("../assets/g2p_en_phonemes.txt").lines().map(String::from).collect();
        Nn { w, phonemes }
    })
}

fn gru(x: &[f32], h: &[f32], w_ih: &[f32], w_hh: &[f32], b_ih: &[f32], b_hh: &[f32]) -> Vec<f32> {
    let mv = |m: &[f32], v: &[f32], b: &[f32]| -> Vec<f32> { (0..3 * H).map(|r| b[r] + m[r * H..(r + 1) * H].iter().zip(v).map(|(a, b)| a * b).sum::<f32>()).collect() };
    let gi = mv(w_ih, x, b_ih);
    let gh = mv(w_hh, h, b_hh);
    let sig = |v: f32| 1.0 / (1.0 + (-v).exp());
    (0..H)
        .map(|k| {
            let r = sig(gi[k] + gh[k]);
            let z = sig(gi[H + k] + gh[H + k]);
            let n = (gi[2 * H + k] + r * gh[2 * H + k]).tanh();
            (1.0 - z) * n + z * h[k]
        })
        .collect()
}

/// ARPAbet guess for a word (g2p_en greedy decoding, longer limit for long words).
pub fn arpabet(word: &str) -> Vec<String> {
    let m = nn();
    let w = &m.w;
    let mut h = vec![0f32; H];
    let ids: Vec<usize> = word.to_lowercase().chars().map(|c| if c.is_ascii_lowercase() { 3 + (c as u8 - b'a') as usize } else { 1 }).chain([2]).collect();
    for i in ids {
        h = gru(&w[0][i * H..(i + 1) * H], &h, &w[1], &w[2], &w[3], &w[4]);
    }
    let mut prev = 2usize;
    let mut out = vec![];
    for _ in 0..(word.len() + 10).max(20) {
        h = gru(&w[5][prev * H..(prev + 1) * H], &h, &w[6], &w[7], &w[8], &w[9]);
        let k = (0..74).map(|r| (r, w[11][r] + w[10][r * H..(r + 1) * H].iter().zip(&h).map(|(a, b)| a * b).sum::<f32>()))
            .fold((0, f32::MIN), |b, (r, v)| if v > b.1 { (r, v) } else { b }).0;
        if k == 3 {
            break;
        }
        out.push(m.phonemes[k].clone());
        prev = k;
    }
    out
}

/// ARPAbet -> the reader's phoneme symbols (misaki), for American or British English.
pub fn arpabet_to_misaki(p: &[String], british: bool) -> String {
    let mut s = String::new();
    for (i, ph) in p.iter().enumerate() {
        let (base, stress) = ph.split_at(ph.trim_end_matches(|c: char| c.is_ascii_digit()).len());
        match stress {
            "1" => s.push('\u{2c8}'),
            "2" => s.push('\u{2cc}'),
            _ => {}
        }
        let next_is_vowel = p.get(i + 1).map(|n| n.chars().last().map(|c| c.is_ascii_digit()).unwrap_or(false)).unwrap_or(false);
        let v: &str = match (base, british) {
            ("AA", false) => "ɑ", ("AA", true) => "ɒ",
            ("AE", false) => "æ", ("AE", true) => "a",
            ("AH", _) if stress == "0" => "ə", ("AH", _) => "ʌ",
            ("AO", false) => "ɔ", ("AO", true) => "ɔː",
            ("AW", _) => "W", ("AY", _) => "I", ("EH", _) => "ɛ",
            ("ER", false) if stress == "0" => "əɹ", ("ER", false) => "ɜɹ",
            ("ER", true) if stress == "0" => "ə", ("ER", true) => "ɜː",
            ("EY", _) => "A", ("IH", _) => "ɪ",
            ("IY", true) if stress != "0" => "iː", ("IY", _) => "i",
            ("OW", false) => "O", ("OW", true) => "Q", ("OY", _) => "Y", ("UH", _) => "ʊ",
            ("UW", true) => "uː", ("UW", false) => "u",
            ("B", _) => "b", ("CH", _) => "ʧ", ("D", _) => "d", ("DH", _) => "ð", ("F", _) => "f", ("G", _) => "ɡ",
            ("HH", _) => "h", ("JH", _) => "ʤ", ("K", _) => "k", ("L", _) => "l", ("M", _) => "m", ("N", _) => "n",
            ("NG", _) => "ŋ", ("P", _) => "p",
            ("R", true) if !next_is_vowel => "", // British English drops r before a consonant
            ("R", _) => "ɹ",
            ("S", _) => "s", ("SH", _) => "ʃ", ("T", _) => "t", ("TH", _) => "θ", ("V", _) => "v", ("W", _) => "w",
            ("Y", _) => "j", ("Z", _) => "z", ("ZH", _) => "ʒ",
            _ => "",
        };
        s.push_str(v);
    }
    s
}

// ------------------------------------------------------------------ the fallback chain
pub static GUESSED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new()); // (word, how it was worked out)

struct Smart {
    british: bool,
}

impl Fallback for Smart {
    fn phonemize(&self, word: &str) -> Result<String, FallbackError> {
        let w = word.to_lowercase();
        let note = |how: &str| GUESSED.lock().unwrap_or_else(|e| e.into_inner()).push((word.to_string(), how.to_string()));
        if let Some(p) = known(!self.british, &w) {
            return Ok(p); // known in the other dialect
        }
        for v in variants(&w) {
            if let Some(p) = known(self.british, &v).or_else(|| known(!self.british, &v)) {
                return Ok(p);
            }
        }
        if let Some(p) = split_known(self.british, &w) {
            note("parts");
            return Ok(p);
        }
        if w.chars().any(|c| c.is_ascii_alphabetic()) {
            let p = arpabet_to_misaki(&arpabet(&w), self.british);
            if !p.is_empty() {
                note("guess");
                return Ok(p);
            }
        }
        Err(FallbackError::NoPhonemes { word: word.to_string() })
    }
}

fn speaker(british: bool) -> &'static G2P {
    static US: OnceLock<G2P> = OnceLock::new();
    static GB: OnceLock<G2P> = OnceLock::new();
    let make = |b: bool| G2P::with_fallback(if b { Language::EnglishGB } else { Language::EnglishUS }, Some(Box::new(Smart { british: b })));
    if british { GB.get_or_init(|| make(true)) } else { US.get_or_init(|| make(false)) }
}

/// Phonemes for a sentence, plus the words whose pronunciation had to be guessed.
pub fn phonemize(text: &str, british: bool) -> (String, Vec<String>) {
    GUESSED.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let ph = speaker(british).g2p(text).map(|(p, _)| p).unwrap_or_default();
    let mut guessed: Vec<String> = GUESSED.lock().unwrap_or_else(|e| e.into_inner()).drain(..).filter(|(_, how)| how == "guess").map(|(w, _)| w).collect();
    guessed.dedup();
    (ph.replace('\u{2753}', ""), guessed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unusual_words_get_a_pronunciation() {
        for british in [true, false] {
            for w in ["encyclopaedia", "encyclopedia", "manoeuvre", "archaeologist", "palaeontology", "colourised", "organisational", "sunflowerseeds",
                      "Glibtastic", "quixotically", "Worcestershire", "chrysanthemum", "xylophonist", "aluminium"] {
                let (p, _) = phonemize(w, british);
                assert!(p.chars().count() >= 3, "{w} ({british}) -> {p:?}");
            }
        }
        let (_, g) = phonemize("The archaeologist read the encyclopaedia.", true);
        assert!(g.is_empty(), "{g:?}");
    }
}
