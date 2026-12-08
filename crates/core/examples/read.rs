use glib_core::*;
fn main() {
    let mut s = config::load();
    for accent in ["british", "american"] {
        s.0.insert("accent".into(), accent.into());
        let t = std::time::Instant::now();
        let r = tts::read_aloud("Add 10 mL/L of water over 1–2 h, then ask the xylophonist about the chrysanthemums.", &s, None).unwrap();
        println!("{accent}: {:.1}s of speech in {:.2}s, guessed {:?}", r.audio.len() as f32 / r.sr as f32, t.elapsed().as_secs_f32(), r.guessed);
        audio::write(std::path::Path::new(&format!("/tmp/read_{accent}.wav")), &r.audio, r.sr, 16).unwrap();
    }
}
