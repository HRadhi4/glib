//! Work that takes a while (Polish, Rebuild, Export, learning the voice) runs one job at a time, in order.

use serde_json::{json, Value};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

pub type Work = Box<dyn FnOnce(&dyn Fn(&str)) -> Result<(), String> + Send>;

struct Job {
    key: String,
    label: String,
    state: String, // queued | running | error
    note: String,
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());

fn queue() -> &'static Mutex<Sender<(String, Work)>> {
    static Q: OnceLock<Mutex<Sender<(String, Work)>>> = OnceLock::new();
    Q.get_or_init(|| {
        let (tx, rx) = channel::<(String, Work)>();
        std::thread::Builder::new().name("glib-worker".into()).spawn(move || {
            for (key, work) in rx {
                set(&key, |j| j.state = "running".into());
                let k = key.clone();
                let note = move |m: &str| set(&k, |j| j.note = m.to_string());
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&note)))
                    .unwrap_or_else(|p| Err(panic_text(&p)));
                match result {
                    Ok(()) => JOBS.lock().unwrap().retain(|j| j.key != key),
                    Err(e) => {
                        crate::log(&format!("job {key} failed: {e}"));
                        set(&key, |j| {
                            j.state = "error".into();
                            j.note = plain(&e);
                        })
                    }
                }
            }
        }).expect("worker thread");
        Mutex::new(tx)
    })
}

pub fn panic_text(p: &Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| "unexpected problem".into())
}

/// Messages a person can act on.
pub fn plain(e: &str) -> String {
    let l = e.to_lowercase();
    if l.contains("memory") && (l.contains("alloc") || l.contains("not enough")) {
        return "The computer ran out of memory. Close other programs and try again.".into();
    }
    e.chars().take(300).collect()
}

fn set(key: &str, f: impl FnOnce(&mut Job)) {
    if let Some(j) = JOBS.lock().unwrap().iter_mut().find(|j| j.key == key) {
        f(j);
    }
}

/// Queue a job unless the same one is already waiting or running.
pub fn submit(key: &str, label: &str, work: Work) {
    {
        let mut jobs = JOBS.lock().unwrap();
        if jobs.iter().any(|j| j.key == key && j.state != "error") {
            return;
        }
        jobs.retain(|j| j.key != key);
        jobs.push(Job { key: key.into(), label: label.into(), state: "queued".into(), note: String::new() });
    }
    let _ = queue().lock().unwrap().send((key.to_string(), work));
}

pub fn list() -> Value {
    Value::Array(JOBS.lock().unwrap().iter().map(|j| json!({"key": j.key, "label": j.label, "state": j.state, "note": j.note})).collect())
}

pub fn busy() -> bool {
    JOBS.lock().unwrap().iter().any(|j| j.state != "error")
}

pub fn clear_errors() {
    JOBS.lock().unwrap().retain(|j| j.state != "error");
}

pub fn forget(key: &str) {
    JOBS.lock().unwrap().retain(|j| !(j.key == key && j.state == "error"));
}
