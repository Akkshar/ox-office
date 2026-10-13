// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bench;

use std::borrow::Cow;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    bench::start_clock();

    tauri::Builder::default()
        .register_uri_scheme_protocol("oxres", |_ctx, request| oxres(request.uri().path()))
        .invoke_handler(tauri::generate_handler![
            bench::mark,
            bench::bench_mode,
            bench::bench_report,
            bench::ping,
            bench::blob,
            bench::stream,
        ])
        .setup(|_app| {
            bench::record("setup");
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running ox-office");
}

/// Serves document resources (images, fonts) to the webview at `http://oxres.localhost/...`,
/// so the browser decodes images off-thread and Rust never holds decoded pixels.
fn oxres(path: &str) -> tauri::http::Response<Cow<'static, [u8]>> {
    let (status, mime, body): (u16, &str, Cow<'static, [u8]>) = match path {
        "/bench/gradient.bmp" => (200, "image/bmp", Cow::Borrowed(bench::gradient_bmp())),
        _ => (404, "text/plain", Cow::Borrowed(b"not found")),
    };
    tauri::http::Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Access-Control-Allow-Origin", "*")
        .body(body)
        .expect("static response is valid")
}
