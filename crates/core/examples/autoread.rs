use glib_core::*;
fn main() {
    let script = "# Welcome\nToday we will plant a small garden. Add 2 L of water to the soil, then wait 10 min.\nMost seeds grow within three days.";
    for accent in ["british", "american"] {
        let p = store::create(&format!("Garden {accent}"), script).unwrap();
        let pid = p["id"].as_str().unwrap().to_string();
        let t = std::time::Instant::now();
        let r = pipeline::autoread(&pid, Some(accent), &|m| println!("  {m}")).unwrap();
        println!("{accent}: {:.1}s -> {}", t.elapsed().as_secs_f32(), r);
        std::fs::copy(r["file"].as_str().unwrap(), format!("/tmp/autoread_{accent}.wav")).unwrap();
    }
}
