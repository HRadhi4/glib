use glib_core::*;
fn main() {
    let s = config::load();
    for f in std::env::args().skip(1) {
        let x = audio::read(std::path::Path::new(&f), 48000).unwrap();
        let t = std::time::Instant::now();
        let w = engines::listen(&x, 48000, &s).unwrap();
        println!("{f}: {:.1}s audio, heard in {:.2}s: {}", x.len() as f32 / 48000.0, t.elapsed().as_secs_f32(),
                 w.iter().map(|h| format!("{}[{:.2}-{:.2}]", h.word, h.start, h.end)).collect::<Vec<_>>().join(" "));
        let t = std::time::Instant::now();
        let y = engines::denoise(&x, 48000, "normal", s.threads()).unwrap();
        println!("   denoised in {:.2}s, len {} vs {}", t.elapsed().as_secs_f32(), y.len(), x.len());
    }
}
