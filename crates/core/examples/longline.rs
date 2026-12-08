use glib_core::*;
fn main() {
    let s = config::load();
    let text = format!("{}and finally ends.", "This is a very long sentence that goes on and on, ".repeat(12));
    let r = tts::read_aloud(&text, &s, Some("bm_fable")).unwrap();
    let (y, sr) = vc::convert(&r.audio, r.sr, &s, &|_| {}).unwrap();
    let y = dsp::resample(&y, sr, 48000);
    let (y, _) = audio::tighten(&y, 48000, 1.2, 0.6);
    let y = master::finish(&y, 48000, -16.0);
    let heard = engines::listen(&y, 48000, &s).unwrap();
    println!("heard {} words, script {} words", heard.len(), text.split_whitespace().count());
    let w: Vec<String> = heard.iter().map(|h| format!("{}@{:.1}", h.word, h.start)).collect();
    println!("{}", w[..45].join(" "));
    let rv = align::review(&text, &heard, &[]);
    for f in rv.flags.iter().take(5) { println!("flag {}", f.text); }
}
