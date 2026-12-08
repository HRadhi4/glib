use glib_core::*;
fn main() {
    let pid = std::env::args().nth(1).unwrap();
    let p = store::load(&pid).unwrap();
    let n = p["lines"].as_array().unwrap().len();
    for i in 0..n {
        let t = std::time::Instant::now();
        let l = pipeline::polish(&pid, i, &|_| {}).unwrap();
        let r = &l["lines"][i]["review"];
        println!("polish {i} {:.1}s state={} slips={} pause={} flags={}", t.elapsed().as_secs_f32(), r["state"], r["slips_removed"], r["pause_removed"],
                 r["flags"].as_array().unwrap().iter().map(|f| f["text"].as_str().unwrap().to_string()).collect::<Vec<_>>().join(" | "));
    }
    for i in [1usize, 5] {
        let t = std::time::Instant::now();
        let l = pipeline::rebuild(&pid, i, &|_| {}).unwrap();
        println!("rebuild {i} {:.1}s {}", t.elapsed().as_secs_f32(), l["lines"][i]["check"]);
    }
    println!("{}", pipeline::export(&pid, &|_| {}).unwrap());
}
