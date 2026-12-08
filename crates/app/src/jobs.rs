//! Work that takes a while (Polish, Rebuild, Export, learning the voice) runs one job at a time, in order.

use serde_json::{json, Value};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

pub type Work = Box<dyn FnOnce(&dyn Fn(&str)) -> Result<(), String> + Send>;

struct Job {
    id: u64,
    key: String,
    label: String,
    state: String, // queued | running | error
    note: String,
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());

static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn lock() -> std::sync::MutexGuard<'static, Vec<Job>> {
    JOBS.lock().unwrap_or_else(|e| e.into_inner())
}

fn queue() -> &'static Mutex<Sender<(u64, Work)>> {
    static Q: OnceLock<Mutex<Sender<(u64, Work)>>> = OnceLock::new();
    Q.get_or_init(|| {
        let (tx, rx) = channel::<(u64, Work)>();
        std::thread::Builder::new().name("glib-worker".into()).spawn(move || {
            for (id, work) in rx {
                set(id, |j| j.state = "running".into());
                let key = lock().iter().find(|j| j.id == id).map(|j| j.key.clone()).unwrap_or_default();
                let note = move |m: &str| set(id, |j| j.note = m.to_string());
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&note)))
                    .unwrap_or_else(|p| Err(panic_text(&p)));
                match result {
                    Ok(()) => lock().retain(|j| j.id != id),
                    Err(e) => {
                        crate::log(&format!("job {key} failed: {e}"));
                        set(id, |j| {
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

fn set(id: u64, f: impl FnOnce(&mut Job)) {
    if let Some(j) = lock().iter_mut().find(|j| j.id == id) {
        f(j);
    }
}

/// Queue a job unless the same one is already waiting. If the same one is running right now, it
/// is queued again, so the newest take or text is always the one that ends up processed.
pub fn submit(key: &str, label: &str, work: Work) {
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    {
        let mut jobs = lock();
        if jobs.iter().any(|j| j.key == key && j.state == "queued") {
            return;
        }
        jobs.retain(|j| !(j.key == key && j.state == "error"));
        jobs.push(Job { id, key: key.into(), label: label.into(), state: "queued".into(), note: String::new() });
    }
    let _ = queue().lock().unwrap_or_else(|e| e.into_inner()).send((id, work));
}

pub fn list() -> Value {
    Value::Array(lock().iter().map(|j| json!({"key": j.key, "label": j.label, "state": j.state, "note": j.note})).collect())
}

pub fn busy() -> bool {
    lock().iter().any(|j| j.state != "error")
}

pub fn clear_errors() {
    lock().retain(|j| j.state != "error");
}

pub fn forget(key: &str) {
    lock().retain(|j| !(j.key == key && j.state == "error"));
}
