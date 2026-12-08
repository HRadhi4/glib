//! Compares what was said with the script, word by word: what to cut (fillers, repeats, false
//! starts) and what to flag (wrong, missing or extra words, and any wrong number).

use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

pub const FILLERS: &[&str] = &["um", "uh", "uhm", "umm", "er", "erm", "ah", "eh", "hmm", "mm", "mhm", "uhh", "hm"];
const ONES: [&str; 20] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
    "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];

fn is_filler(w: &str) -> bool {
    FILLERS.contains(&w)
}

fn number_word_set() -> &'static HashSet<&'static str> {
    static S: OnceLock<HashSet<&'static str>> = OnceLock::new();
    S.get_or_init(|| {
        let mut s: HashSet<&str> = ONES.iter().copied().collect();
        s.extend(TENS[2..].iter().copied());
        s.extend(["hundred", "thousand", "point", "and", "oh"]);
        s
    })
}
pub fn is_number_word(w: &str) -> bool {
    number_word_set().contains(w)
}

/// Spoken unit names -> the short written form, so "5 km/h" matches "five kilometres per hour".
fn units() -> &'static HashMap<&'static str, &'static str> {
    static U: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    U.get_or_init(|| {
        let table: &[(&str, &str)] = &[
            ("ml", "milliliter milliliters millilitre millilitres mil mils"), ("kg", "kilogram kilograms kilo kilos"),
            ("mg", "milligram milligrams"), ("mcg", "microgram micrograms"), ("g", "gram grams"),
            ("km", "kilometer kilometers kilometre kilometres"), ("min", "minute minutes mins"),
            ("h", "hour hours hr hrs"), ("l", "liter liters litre litres"),
            ("cm", "centimeter centimeters centimetre centimetres"), ("wk", "week weeks"),
            ("mmol", "millimole millimoles"), ("meq", "milliequivalent milliequivalents"),
        ];
        let mut m = HashMap::new();
        for (short, longs) in table {
            for l in longs.split(' ') {
                m.insert(l, *short);
            }
        }
        m
    })
}

pub fn number_words(n: u64) -> Vec<String> {
    let n_ = n as usize;
    if n < 20 {
        return vec![ONES[n_].into()];
    }
    if n < 100 {
        let mut v = vec![TENS[n_ / 10].to_string()];
        if n % 10 != 0 {
            v.push(ONES[n_ % 10].into());
        }
        return v;
    }
    if n < 1000 {
        let mut v = vec![ONES[n_ / 100].to_string(), "hundred".into()];
        if n % 100 != 0 {
            v.extend(number_words(n % 100));
        }
        return v;
    }
    if n < 1_000_000 {
        let mut v = number_words(n / 1000);
        v.push("thousand".into());
        if n % 1000 != 0 {
            v.extend(number_words(n % 1000));
        }
        return v;
    }
    n.to_string().chars().map(|d| ONES[d.to_digit(10).unwrap() as usize].to_string()).collect()
}

fn spoken_number(tok: &str) -> Vec<String> {
    let (whole, frac) = tok.split_once('.').unwrap_or((tok, ""));
    let mut out = if whole.is_empty() { vec![] } else { number_words(whole.parse().unwrap_or(0)) };
    if !frac.is_empty() {
        out.push("point".into());
        out.extend(frac.chars().map(|d| ONES[d.to_digit(10).unwrap_or(0) as usize].to_string()));
    }
    out
}

/// Replace written forms with how they are spoken (longest first, whole words, any case).
pub fn apply_say_as(text: &str, say_as: &[(String, String)]) -> String {
    let mut pairs: Vec<&(String, String)> = say_as.iter().filter(|(w, _)| !w.trim().is_empty()).collect();
    pairs.sort_by_key(|(w, _)| std::cmp::Reverse(w.len()));
    let mut t = text.to_string();
    for (w, s) in pairs {
        let re = Regex::new(&format!(r"(?i)(^|[^A-Za-z0-9]){}($|[^A-Za-z0-9])", regex::escape(w.trim()))).unwrap();
        // run twice so neighbouring matches sharing a separator are both replaced
        for _ in 0..2 {
            t = re.replace_all(&t, |c: &regex::Captures| format!("{}{}{}", &c[1], s, &c[2])).into_owned();
        }
    }
    t
}

#[derive(Clone, Debug)]
pub struct Tok {
    pub w: String,   // comparison form
    pub raw: String, // as written
    pub sid: usize,  // index of the written token it came from
}

/// Text -> comparison tokens. Numbers become words; 'and' inside numbers is dropped.
pub fn words(text: &str) -> Vec<Tok> {
    static RE: OnceLock<[Regex; 4]> = OnceLock::new();
    let re = RE.get_or_init(|| [
        Regex::new(r"(\d),(\d{3})").unwrap(),
        Regex::new(r"([A-Za-z])/([A-Za-z])").unwrap(),
        Regex::new(r"\d+(?:\.\d+)?|[A-Za-z]+(?:'[A-Za-z]+)?").unwrap(),
        Regex::new(r"x").unwrap(),
    ]);
    let t = text.replace('%', " percent ").replace('&', " and ").replace('\u{2019}', "'");
    let t = re[0].replace_all(&t, "$1$2");
    let t = re[1].replace_all(&t, "$1 per $2");
    let mut out = vec![];
    for (sid, m) in re[2].find_iter(&t).enumerate() {
        let raw = m.as_str();
        if raw.as_bytes()[0].is_ascii_digit() {
            out.extend(spoken_number(raw).into_iter().map(|w| Tok { w, raw: raw.into(), sid }));
        } else {
            let w = raw.to_lowercase().replace('\'', "");
            let w = units().get(w.as_str()).map(|s| s.to_string()).unwrap_or(w);
            out.push(Tok { w, raw: raw.into(), sid });
        }
    }
    let n = out.len();
    (0..n)
        .filter(|&i| !(out[i].w == "and" && i > 0 && i + 1 < n && is_number_word(&out[i - 1].w) && is_number_word(&out[i + 1].w)))
        .map(|i| out[i].clone())
        .collect()
}

/// difflib.SequenceMatcher(None, a, b).ratio()
fn ratio(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    fn matches(a: &[char], b: &[char]) -> usize {
        let (mut best, mut bi, mut bj) = (0, 0, 0);
        for i in 0..a.len() {
            for j in 0..b.len() {
                let mut k = 0;
                while i + k < a.len() && j + k < b.len() && a[i + k] == b[j + k] {
                    k += 1;
                }
                if k > best {
                    best = k;
                    bi = i;
                    bj = j;
                }
            }
        }
        if best == 0 {
            return 0;
        }
        best + matches(&a[..bi], &b[..bj]) + matches(&a[bi + best..], &b[bj + best..])
    }
    let t = a.len() + b.len();
    if t == 0 { 1.0 } else { 2.0 * matches(&a, &b) as f64 / t as f64 }
}

pub fn likeness(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    if a.trim_end_matches('s') == b.trim_end_matches('s') {
        return 0.95;
    }
    ratio(a, b)
}

pub fn same(a: &str, b: &str) -> bool {
    let r = likeness(a, b);
    r >= 0.95 || (a.chars().count().min(b.chars().count()) >= 5 && r >= 0.80)
}

/// a is a cut-off beginning of b (a false start such as "recor-" before "recording").
fn starts(a: &str, b: &str) -> bool {
    !a.is_empty() && b.len() > a.len() && b.starts_with(a)
}

fn joined(word: &str, pieces: &[String]) -> f64 {
    let whole: String = pieces.concat();
    if whole == word {
        return 0.05;
    }
    if pieces.iter().any(|p| is_filler(p)) || pieces.windows(2).any(|w| same(&w[0], &w[1]) || starts(&w[0], &w[1])) {
        return 0.0;
    }
    if word.len() >= 6 && whole.chars().next() == word.chars().next() && whole.ends_with(&word[word.len() - 2..]) && likeness(&whole, word) >= 0.88 {
        return 0.35;
    }
    0.0
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    Ok,
    Near,
    Wrong,
    Extra,
    Missing,
}

/// Best word-by-word pairing: (kind, script indexes, heard indexes).
pub fn align(script: &[String], heard: &[String]) -> Vec<(Step, Vec<usize>, Vec<usize>)> {
    let (n, m) = (script.len(), heard.len());
    const INF: f64 = 1e18;
    let mut cost = vec![vec![INF; m + 1]; n + 1];
    let mut back: Vec<Vec<Option<(Step, usize, usize)>>> = vec![vec![None; m + 1]; n + 1];
    cost[0][0] = 0.0;
    for i in 0..=n {
        for j in 0..=m {
            let c = cost[i][j];
            if c >= INF {
                continue;
            }
            let mut relax = |cost: &mut Vec<Vec<f64>>, ii: usize, jj: usize, v: f64, s: (Step, usize, usize)| {
                if v < cost[ii][jj] {
                    cost[ii][jj] = v;
                    back[ii][jj] = Some(s);
                }
            };
            if i < n && j < m {
                let (a, b) = (&script[i], &heard[j]);
                if same(a, b) {
                    relax(&mut cost, i + 1, j + 1, c, (Step::Ok, 1, 1));
                } else if likeness(a, b) >= 0.6 && a.chars().count().min(b.chars().count()) >= 3 && !(is_number_word(a) && is_number_word(b)) {
                    relax(&mut cost, i + 1, j + 1, c + 0.6, (Step::Near, 1, 1));
                } else {
                    relax(&mut cost, i + 1, j + 1, c + 1.3, (Step::Wrong, 1, 1));
                }
            }
            if j < m {
                relax(&mut cost, i, j + 1, c + if is_filler(&heard[j]) { 0.4 } else { 1.0 }, (Step::Extra, 0, 1));
            }
            if i < n {
                relax(&mut cost, i + 1, j, c + 1.0, (Step::Missing, 1, 0));
            }
            for k in 2..=4 {
                if i < n && j + k <= m {
                    let r = joined(&script[i], &heard[j..j + k]);
                    if r > 0.0 {
                        relax(&mut cost, i + 1, j + k, c + r, (Step::Ok, 1, k));
                    }
                }
                if j < m && i + k <= n && script[i..i + k].concat() == heard[j] {
                    relax(&mut cost, i + k, j + 1, c + 0.05, (Step::Ok, k, 1));
                }
            }
        }
    }
    let mut steps = vec![];
    let (mut i, mut j) = (n, m);
    while i > 0 || j > 0 {
        let (kind, di, dj) = back[i][j].expect("alignment path");
        steps.push((kind, (i - di..i).collect(), (j - dj..j).collect()));
        i -= di;
        j -= dj;
    }
    steps.reverse();
    steps
}

/// One word the listener heard, with times in seconds.
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct Heard {
    pub word: String,
    pub start: f32,
    pub end: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Flag {
    pub kind: String,
    pub text: String,
    pub hard: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Review {
    pub heard: String,
    pub cuts: Vec<(f32, f32)>,
    pub fillers_cut: usize,
    pub repeats_cut: usize,
    pub flags: Vec<Flag>,
    pub view: Vec<Value>,
    pub matched: usize,
    pub script_words: usize,
}

impl Review {
    /// How far a take is from the script: lower is better.
    pub fn score(&self) -> f64 {
        let hard = self.flags.iter().filter(|f| f.hard).count();
        (3 * hard + (self.flags.len() - hard) + 2 * (self.fillers_cut + self.repeats_cut)) as f64
    }
}

/// Compare a take with the script. A "say it this way" entry is accepted written or spoken.
pub fn review(script_text: &str, heard: &[Heard], say_as: &[(String, String)]) -> Review {
    let best = review_one(script_text, heard);
    let spoken = apply_say_as(script_text, say_as);
    if spoken != script_text && best.score() > 0.0 {
        let other = review_one(&spoken, heard);
        if other.score() < best.score() {
            return other;
        }
    }
    best
}

struct H {
    w: String,
    raw: String,
    start: f32,
    end: f32,
    stutter: bool,
}

fn review_one(script_text: &str, heard_words: &[Heard]) -> Review {
    static ST: OnceLock<Regex> = OnceLock::new();
    let st = ST.get_or_init(|| Regex::new(r"\b(\w{1,3})-(\w+)").unwrap());
    let script = words(script_text);
    let mut heard: Vec<H> = vec![];
    for hw in heard_words {
        let lw = hw.word.to_lowercase();
        let stutter = st.captures(&lw).map(|c| c[2].starts_with(&c[1])).unwrap_or(false);
        let toks = words(&hw.word);
        let use_: Vec<Tok> = if stutter { toks.last().cloned().into_iter().collect() } else { toks };
        for t in use_ {
            heard.push(H { w: t.w, raw: t.raw, start: hw.start, end: hw.end, stutter });
        }
    }
    let n = heard.len();
    let keep: Vec<bool> = (0..n)
        .map(|i| !(heard[i].w == "and" && i > 0 && i + 1 < n && is_number_word(&heard[i - 1].w) && is_number_word(&heard[i + 1].w)))
        .collect();
    let heard: Vec<H> = heard.into_iter().zip(keep).filter(|(_, k)| *k).map(|(h, _)| h).collect();
    let s_w: Vec<String> = script.iter().map(|t| t.w.clone()).collect();
    let h_w: Vec<String> = heard.iter().map(|h| h.w.clone()).collect();
    let steps = align(&s_w, &h_w);

    let mut role: HashMap<usize, Step> = HashMap::new();
    for (k, _, hi) in &steps {
        for &j in hi {
            role.insert(j, *k);
        }
    }
    let mut cut: BTreeSet<usize> = (0..h_w.len()).filter(|j| role.get(j) == Some(&Step::Extra) && is_filler(&h_w[*j])).collect();
    let seq: Vec<usize> = (0..h_w.len()).filter(|j| !cut.contains(j)).collect();
    let mut runs: Vec<Vec<usize>> = vec![];
    for (i, j) in seq.iter().enumerate() {
        if role.get(j) == Some(&Step::Extra) {
            match runs.last_mut() {
                Some(r) if *r.last().unwrap() == i - 1 => r.push(i),
                _ => runs.push(vec![i]),
            }
        }
    }
    let echo = |a: &[usize], b: &[usize]| a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| same(&h_w[seq[x]], &h_w[seq[y]]) || starts(&h_w[seq[x]], &h_w[seq[y]]));
    for run in &runs {
        let l = run.len();
        let after: Vec<usize> = (run[l - 1] + 1..run[l - 1] + 1 + l).collect();
        let before: Vec<usize> = if run[0] >= l { (run[0] - l..run[0]).collect() } else { vec![] };
        if *after.last().unwrap() < seq.len() && echo(run, &after) {
            cut.extend(run.iter().map(|&i| seq[i])); // said twice: drop the first go
        } else if !before.is_empty() && echo(&before, run) {
            cut.extend(before.iter().map(|&i| seq[i])); // keep the later, cleaner go
            for &i in &before {
                role.insert(seq[i], Step::Extra);
            }
            for &i in run {
                role.insert(seq[i], Step::Ok);
            }
        } else {
            for &i in run {
                let w = &h_w[seq[i]];
                let nxt = if i + 1 < seq.len() { h_w[seq[i + 1]].as_str() } else { "" };
                let prv = if i > 0 { h_w[seq[i - 1]].as_str() } else { "" };
                if same(w, nxt) || starts(w, nxt) || (!prv.is_empty() && same(w, prv)) {
                    cut.insert(seq[i]);
                }
            }
        }
    }
    let spans: Vec<(f32, f32)> = cut
        .iter()
        .map(|&j| {
            let end = if j + 1 < heard.len() { heard[j + 1].start } else { heard[j].end };
            (heard[j].start, end.max(heard[j].start + 0.05))
        })
        .collect();

    let mut flags = vec![];
    let mut view = vec![];
    let mut last_sid: Option<usize> = None;
    let flag = |kind: &str, text: String, hard: bool| Flag { kind: kind.into(), text, hard };
    for (kind, si, hi) in &steps {
        let mut seen = vec![];
        for &i in si {
            if !seen.contains(&script[i].raw) {
                seen.push(script[i].raw.clone());
            }
        }
        let s_txt = seen.join(" ");
        let h_txt = hi.iter().map(|&j| heard[j].raw.as_str()).collect::<Vec<_>>().join(" ");
        let is_num = si.iter().any(|&i| script[i].raw.as_bytes()[0].is_ascii_digit());
        match kind {
            Step::Extra => {
                let j = hi[0];
                if cut.contains(&j) {
                    let why = if is_filler(&h_w[j]) { "filler" } else { "repeat" };
                    view.push(json!({"t": heard[j].raw, "k": "cut", "why": why}));
                } else if role.get(&j) == Some(&Step::Ok) {
                    view.push(json!({"t": heard[j].raw, "k": "ok"}));
                } else {
                    view.push(json!({"t": heard[j].raw, "k": "extra"}));
                    flags.push(flag("extra", format!("Extra word not in the script: \u{201c}{h_txt}\u{201d}"), true));
                }
            }
            Step::Missing => {
                view.push(json!({"t": s_txt, "k": "missing"}));
                last_sid = Some(script[*si.last().unwrap()].sid);
                let t = if is_num { format!("Check the number \u{201c}{s_txt}\u{201d}") } else { format!("Missing word: \u{201c}{s_txt}\u{201d}") };
                flags.push(flag("missing", t, true));
            }
            Step::Wrong => {
                view.push(json!({"t": h_txt, "k": "wrong", "want": s_txt}));
                last_sid = Some(script[*si.last().unwrap()].sid);
                flags.push(flag("wrong", format!("Wrong word: said \u{201c}{h_txt}\u{201d}, script says \u{201c}{s_txt}\u{201d}"), true));
            }
            Step::Near => {
                view.push(json!({"t": h_txt, "k": "near", "want": s_txt}));
                last_sid = Some(script[*si.last().unwrap()].sid);
                flags.push(flag("near", format!("Check this word: heard \u{201c}{h_txt}\u{201d} for \u{201c}{s_txt}\u{201d}"), false));
            }
            Step::Ok => {
                if hi.iter().any(|j| cut.contains(j)) {
                    view.push(json!({"t": h_txt, "k": "cut", "why": "repeat"}));
                } else {
                    let mut shown = vec![];
                    for &i in si {
                        if Some(script[i].sid) != last_sid {
                            shown.push(script[i].raw.clone());
                            last_sid = Some(script[i].sid);
                        }
                    }
                    if !shown.is_empty() {
                        view.push(json!({"t": shown.join(" "), "k": "ok"}));
                    }
                }
                if hi.iter().any(|&j| heard[j].stutter) {
                    flags.push(flag("stutter", format!("Stutter inside the word \u{201c}{s_txt}\u{201d}"), true));
                }
            }
        }
    }
    let n_fill = cut.iter().filter(|&&j| is_filler(&h_w[j])).count();
    Review {
        heard: heard.iter().map(|h| h.raw.as_str()).collect::<Vec<_>>().join(" "),
        cuts: spans,
        fillers_cut: n_fill,
        repeats_cut: cut.len() - n_fill,
        flags,
        view,
        matched: steps.iter().filter(|(k, _, _)| *k == Step::Ok).map(|(_, si, _)| si.len()).sum(),
        script_words: s_w.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn h(s: &str) -> Vec<Heard> {
        s.split_whitespace().enumerate().map(|(i, w)| Heard { word: w.into(), start: i as f32 * 0.4, end: i as f32 * 0.4 + 0.3 }).collect()
    }
    fn flags(s: &str, said: &str) -> (Vec<String>, usize, usize) {
        let r = review(s, &h(said), &[("NASA".into(), "nasa".into())]);
        (r.flags.iter().map(|f| f.kind.clone()).collect(), r.fillers_cut, r.repeats_cut)
    }
    #[test]
    fn behaviour_matches_the_earlier_glib() {
        assert_eq!(flags("The train is running fast at 90 laps per minute.", "The train is um running fast at 90 laps per minute"), (vec![], 1, 0));
        assert_eq!(flags("The train is running fast.", "The train is the train is running fast"), (vec![], 0, 3));
        assert_eq!(flags("We start at the old bridge.", "We start at the old the old bridge"), (vec![], 0, 2));
        assert_eq!(flags("Give 2 mL/kg of it.", "Give two mils per kilo of it"), (vec![], 0, 0));
        assert_eq!(flags("Sodium is 170.6 today.", "Sodium is one hundred and seventy point six today"), (vec![], 0, 0));
        assert_eq!(flags("Set it to 5.", "Set it to 6").0, vec!["wrong"]);
        assert_eq!(flags("The market has 40 stalls.", "The market has fifty stalls").0, vec!["wrong"]);
        assert_eq!(flags("Calculate the FAQ first.", "Calculate the f a q first"), (vec![], 0, 0));
        assert_eq!(flags("Thank you for walking with me.", "Thank you for walking with with me"), (vec![], 0, 1));
        assert_eq!(flags("Check the blood gas.", "Check the b-b-blood gas").0, vec!["stutter"]);
        assert_eq!(flags("Most plants grow within three days.", "Most plants grow in three days").0, vec!["wrong"]);
        assert_eq!(flags("Welcome to NASA.", "Welcome to nasa"), (vec![], 0, 0));
    }
    #[test]
    fn cuts_are_timed() {
        let r = review("The train is running fast.", &h("The train is um running fast"), &[]);
        assert_eq!(r.cuts.len(), 1);
        assert!((r.cuts[0].0 - 1.2).abs() < 1e-4 && (r.cuts[0].1 - 1.6).abs() < 1e-4);
    }
}
