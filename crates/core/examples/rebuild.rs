use glib_core::*;
fn main() {
    let mut s = config::load();
    s.0.insert("voice_engine".into(), std::env::args().nth(1).unwrap_or("match".into()).into());
    let t = std::time::Instant::now();
    let reader = vc::pick_reader(&s);
    println!("reader {reader} picked in {:.1}s", t.elapsed().as_secs_f32());
    let r = tts::read_aloud("Today we will look at how to plant seeds safely, one simple step at a time.", &s, Some(&reader)).unwrap();
    let t = std::time::Instant::now();
    let (y, sr) = vc::convert(&r.audio, r.sr, &s, &|m| println!("  {m}")).unwrap();
    println!("converted {:.1}s in {:.2}s", y.len() as f32 / sr as f32, t.elapsed().as_secs_f32());
    let y = master::finish(&dsp::resample(&y, sr, 48000), 48000, -16.0);
    audio::write(std::path::Path::new("/tmp/rebuilt.wav"), &y, 48000, 24).unwrap();
}
