//! Startup marks, written as the same JSON shape `ox-shell` produces so `tools/bench/startup.ps1`
//! can measure both shells.

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static MAIN_START: OnceLock<Instant> = OnceLock::new();
static MARKS: Mutex<Vec<(&'static str, f64)>> = Mutex::new(Vec::new());

pub fn start_clock() {
    MAIN_START.get_or_init(Instant::now);
}

fn since_main_ms() -> f64 {
    MAIN_START
        .get()
        .map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0)
}

pub fn record(name: &'static str) {
    MARKS.lock().unwrap().push((name, since_main_ms()));
}

pub fn enabled() -> bool {
    std::env::var_os("OX_BENCH_OUT").is_some()
}

/// p50/p99/max of a list of millisecond timings.
pub fn stats(xs: &[f64]) -> serde_json::Value {
    let mut s = xs.to_vec();
    s.sort_by(f64::total_cmp);
    let q = |p: f64| {
        s.get(((p * s.len() as f64) as usize).min(s.len().saturating_sub(1)))
            .copied()
            .unwrap_or(f64::NAN)
    };
    let r = |x: f64| (x * 1000.0).round() / 1000.0;
    serde_json::json!({ "n": s.len(), "p50": r(q(0.5)), "p99": r(q(0.99)), "max": r(s.last().copied().unwrap_or(f64::NAN)) })
}

pub fn write_report(ui: serde_json::Value) {
    let Some(path) = std::env::var_os("OX_BENCH_OUT") else {
        return;
    };
    let marks: serde_json::Map<_, _> = MARKS
        .lock()
        .unwrap()
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).into()))
        .collect();
    let out = serde_json::json!({
        "pre_main_ms": pre_main_ms(),
        "marks_ms_since_main": marks,
        "ui": ui,
    });
    let _ = std::fs::write(path, serde_json::to_vec_pretty(&out).unwrap());
}

/// Milliseconds from process creation to `main`.
#[cfg(windows)]
fn pre_main_ms() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    let ticks = |ft: FILETIME| (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user, mut now) = (zero, zero, zero, zero, zero);
    // SAFETY: all out-pointers are valid FILETIMEs on the stack; the pseudo-handle needs no close.
    let ok = unsafe {
        GetSystemTimePreciseAsFileTime(&mut now);
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return f64::NAN;
    }
    ticks(now).saturating_sub(ticks(created)) as f64 / 10_000.0 - since_main_ms()
}

#[cfg(not(windows))]
fn pre_main_ms() -> f64 {
    f64::NAN
}
