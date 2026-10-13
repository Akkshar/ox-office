//! M0 spikes A and B: startup timestamps and IPC throughput.
//!
//! The UI reports marks with [`mark`]. When `OX_BENCH_OUT` is set, it also runs the IPC bench and
//! sends a report, which [`bench_report`] writes to that path as JSON for `tools/bench/startup.ps1`.

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use tauri::ipc::{Channel, InvokeResponseBody, Response};

static MAIN_START: OnceLock<Instant> = OnceLock::new();
static MARKS: Mutex<Vec<(String, f64)>> = Mutex::new(Vec::new());

pub fn start_clock() {
    MAIN_START.get_or_init(Instant::now);
}

fn since_main_ms() -> f64 {
    MAIN_START
        .get()
        .map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0)
}

pub fn record(name: &str) {
    MARKS
        .lock()
        .unwrap()
        .push((name.to_owned(), since_main_ms()));
}

/// Milliseconds from process creation to `main`: loader, DLL imports and CRT init.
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
    // FILETIME is in 100 ns units; `now` is taken after main started, so subtract elapsed.
    (ticks(now).saturating_sub(ticks(created))) as f64 / 10_000.0 - since_main_ms()
}

#[cfg(not(windows))]
fn pre_main_ms() -> f64 {
    f64::NAN
}

#[tauri::command]
pub fn mark(name: String) {
    record(&name);
}

#[tauri::command]
pub fn bench_mode() -> bool {
    std::env::var_os("OX_BENCH_OUT").is_some()
}

#[tauri::command]
pub fn bench_report(report: serde_json::Value) -> Result<(), String> {
    let Some(path) = std::env::var_os("OX_BENCH_OUT") else {
        return Ok(());
    };
    let marks: serde_json::Map<_, _> = MARKS
        .lock()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), (*v).into()))
        .collect();
    let out = serde_json::json!({
        "pre_main_ms": pre_main_ms(),
        "marks_ms_since_main": marks,
        "ui": report,
    });
    std::fs::write(path, serde_json::to_vec_pretty(&out).unwrap()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ping(n: u32) -> u32 {
    n
}

/// Returns `len` bytes as a raw ArrayBuffer (no JSON).
#[tauri::command]
pub fn blob(len: usize) -> Response {
    Response::new(pattern(len))
}

/// Streams `chunks` raw buffers of `chunk_len` bytes over a channel, as background layout will.
#[tauri::command]
pub fn stream(
    chunks: u32,
    chunk_len: usize,
    on_chunk: Channel<InvokeResponseBody>,
) -> Result<(), String> {
    for _ in 0..chunks {
        on_chunk
            .send(InvokeResponseBody::Raw(pattern(chunk_len)))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| i as u8).collect()
}

/// A 1024×1024 24-bit BMP, used to time image fetches through the `oxres` scheme.
pub fn gradient_bmp() -> &'static [u8] {
    static BMP: OnceLock<Vec<u8>> = OnceLock::new();
    BMP.get_or_init(|| {
        const W: u32 = 1024;
        const H: u32 = 1024;
        let pixels = (W * H * 3) as usize; // rows are 3072 bytes: already 4-byte aligned
        let mut v = Vec::with_capacity(54 + pixels);
        // BITMAPFILEHEADER
        v.extend_from_slice(b"BM");
        v.extend_from_slice(&(54 + pixels as u32).to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&54u32.to_le_bytes());
        // BITMAPINFOHEADER; negative height = top-down rows
        v.extend_from_slice(&40u32.to_le_bytes());
        v.extend_from_slice(&(W as i32).to_le_bytes());
        v.extend_from_slice(&(-(H as i32)).to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&24u16.to_le_bytes());
        v.extend_from_slice(&[0; 24]); // BI_RGB, size, resolution, palette: all zero
        for y in 0..H {
            for x in 0..W {
                v.extend_from_slice(&[(x / 4) as u8, (y / 4) as u8, 160]); // BGR
            }
        }
        v
    })
}
