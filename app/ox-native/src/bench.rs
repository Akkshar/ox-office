//! Startup marks for `tools/bench/startup.ps1` (enabled by `OX_BENCH_OUT`). Keys match the
//! earlier shells: `setup` = window created, `js_start` = document laid out, `first_frame`.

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
    let out =
        serde_json::json!({ "pre_main_ms": pre_main_ms(), "marks_ms_since_main": marks, "ui": ui });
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
