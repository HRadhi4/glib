use glib_core::*;
fn main() {
    let s = config::load();
    let t = "Add 10 mL/L of water over 1–2 h, then ask the xylophonist about the chrysanthemums.";
    tts::read_aloud(t, &s, Some("bm_george")).unwrap();
    let t0 = std::time::Instant::now();
    let mut n = 0.0;
    for _ in 0..3 { n = tts::read_aloud(t, &s, Some("bm_george")).unwrap().audio.len() as f32 / 24000.0; }
    println!("rust kokoro per call {:.2} {:.1} threads {}", t0.elapsed().as_secs_f32() / 3.0, n, s.threads());
}
