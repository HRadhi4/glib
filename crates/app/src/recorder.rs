//! Microphone recording (WASAPI on Windows), one mono take at a time, kept at Glib's 48 kHz.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde_json::{json, Value};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

struct Live {
    stop: Sender<()>,
    done: std::sync::mpsc::Receiver<()>,
    buf: Arc<Mutex<Vec<f32>>>,
    meter: Arc<Mutex<(f32, f32)>>, // (level, peak)
    sr: u32,
    target: Value,
}
static LIVE: Mutex<Option<Live>> = Mutex::new(None);

fn inputs() -> Vec<cpal::Device> {
    cpal::default_host().input_devices().map(|d| d.collect()).unwrap_or_default()
}

pub fn devices() -> Value {
    let default = cpal::default_host().default_input_device().and_then(|d| d.name().ok());
    Value::Array(inputs().iter().enumerate().filter_map(|(i, d)| {
        let name = d.name().ok()?;
        Some(json!({"id": i, "name": name, "default": Some(&name) == default.as_ref()}))
    }).collect())
}

fn feed(data: &[f32], ch: usize, buf: &Arc<Mutex<Vec<f32>>>, meter: &Arc<Mutex<(f32, f32)>>) {
    let mono: Vec<f32> = data.chunks(ch.max(1)).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    if mono.is_empty() {
        return;
    }
    let rms = (mono.iter().map(|v| v * v).sum::<f32>() / mono.len() as f32).sqrt();
    let pk = mono.iter().fold(0f32, |m, v| m.max(v.abs()));
    {
        let mut m = meter.lock().unwrap_or_else(|e| e.into_inner());
        m.0 = rms;
        m.1 = m.1.max(pk);
    }
    buf.lock().unwrap_or_else(|e| e.into_inner()).extend(mono);
}

/// Start recording. `target` says what the take is for (a line or a voice sample).
pub fn start(target: Value, device: Option<String>) -> Result<(), String> {
    let mut g = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_some() {
        return Err("Already recording.".into());
    }
    let host = cpal::default_host();
    let dev = device.and_then(|d| d.parse::<usize>().ok()).and_then(|i| inputs().into_iter().nth(i))
        .or_else(|| host.default_input_device())
        .ok_or("No microphone was found.")?;
    let cfg = dev.default_input_config().map_err(|e| e.to_string())?;
    let sr = cfg.sample_rate().0;
    let ch = cfg.channels() as usize;
    let fmt = cfg.sample_format();
    let buf = Arc::new(Mutex::new(Vec::<f32>::new()));
    let meter = Arc::new(Mutex::new((0f32, 0f32)));
    let (stop_tx, stop_rx) = channel::<()>();
    let (ready_tx, ready_rx) = channel::<Result<(), String>>();
    let (done_tx, done_rx) = channel::<()>();
    let (b, m) = (buf.clone(), meter.clone());
    // the stream lives on its own thread (audio streams must stay on the thread that made them)
    std::thread::spawn(move || {
        let conf: cpal::StreamConfig = cfg.into();
        let err = |e| crate::log(&format!("microphone: {e}"));
        let stream = match fmt {
            cpal::SampleFormat::F32 => dev.build_input_stream(&conf, move |d: &[f32], _: &_| feed(d, ch, &b, &m), err, None),
            cpal::SampleFormat::I16 => dev.build_input_stream(&conf, move |d: &[i16], _: &_| {
                let f: Vec<f32> = d.iter().map(|v| *v as f32 / 32768.0).collect();
                feed(&f, ch, &b, &m)
            }, err, None),
            cpal::SampleFormat::I32 => dev.build_input_stream(&conf, move |d: &[i32], _: &_| {
                let f: Vec<f32> = d.iter().map(|v| *v as f32 / 2147483648.0).collect();
                feed(&f, ch, &b, &m)
            }, err, None),
            cpal::SampleFormat::U16 => dev.build_input_stream(&conf, move |d: &[u16], _: &_| {
                let f: Vec<f32> = d.iter().map(|v| (*v as f32 - 32768.0) / 32768.0).collect();
                feed(&f, ch, &b, &m)
            }, err, None),
            other => {
                let _ = ready_tx.send(Err(format!("unsupported microphone format {other:?}")));
                return;
            }
        };
        match stream.map_err(|e| e.to_string()).and_then(|s| s.play().map(|_| s).map_err(|e| e.to_string())) {
            Ok(s) => {
                let _ = ready_tx.send(Ok(()));
                let _ = stop_rx.recv();
                drop(s);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        }
        let _ = done_tx.send(());
    });
    match ready_rx.recv_timeout(std::time::Duration::from_secs(8)) {
        Ok(r) => r?,
        Err(_) => {
            let _ = stop_tx.send(()); // let go of the microphone if it ever wakes up
            return Err("the microphone did not respond".into());
        }
    }
    *g = Some(Live { stop: stop_tx, done: done_rx, buf, meter, sr, target });
    Ok(())
}

/// Stop recording; returns the take at 48 kHz and what it was for.
pub fn stop() -> Result<(Vec<f32>, Value), String> {
    let live = LIVE.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or("Not recording.")?;
    let _ = live.stop.send(());
    let _ = live.done.recv_timeout(std::time::Duration::from_secs(3));
    let x = std::mem::take(&mut *live.buf.lock().unwrap_or_else(|e| e.into_inner()));
    Ok((glib_core::dsp::resample(&x, live.sr, glib_core::config::SR), live.target))
}

pub fn on() -> bool {
    LIVE.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

pub fn status() -> Value {
    let g = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    match g.as_ref() {
        Some(l) => {
            let (level, peak) = *l.meter.lock().unwrap_or_else(|e| e.into_inner());
            let secs = l.buf.lock().unwrap_or_else(|e| e.into_inner()).len() as f64 / l.sr as f64;
            json!({"on": true, "target": l.target, "level": ((level * 6.0).min(1.0) as f64 * 1000.0).round() / 1000.0,
                   "seconds": (secs * 10.0).round() / 10.0, "too_loud": peak > 0.98})
        }
        None => json!({"on": false, "target": null, "level": 0, "seconds": 0, "too_loud": false}),
    }
}
