//! Test automation: a tiny HTTP server on 127.0.0.1 (only with `--automation <port>` or
//! `OX_AUTOMATION_PORT`) that drives the app through the same code paths as the keyboard,
//! mouse and menus. The window stays hidden, and dialogs are replaced by explicit paths, so
//! tests never touch the desktop. Used by the Playwright suite in `tests/e2e`.
//!
//!     POST /cmd   {"op": "type", "text": "Hello"}   -> {"ok": true, "state": {...}}
//!     GET  /health                                   -> ok

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::Duration;

use winit::event_loop::EventLoopProxy;

use crate::UserEvent;

/// The port to serve on, from `--automation <port>` or `OX_AUTOMATION_PORT`.
pub fn port_from_env() -> Option<u16> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--automation" {
            return args.next().and_then(|p| p.parse().ok());
        }
    }
    std::env::var("OX_AUTOMATION_PORT").ok()?.parse().ok()
}

/// Starts the server thread. Each request is handed to the UI thread and answered with the
/// JSON it returns.
pub fn serve(port: u16, proxy: EventLoopProxy<UserEvent>) {
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("automation: can't listen on 127.0.0.1:{port}: {e}");
            return;
        }
    };
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                let _ = handle(stream, &proxy);
            });
        }
    });
}

fn handle(mut stream: TcpStream, proxy: &EventLoopProxy<UserEvent>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; length.min(16 << 20)];
    reader.read_exact(&mut body)?;
    let mut parts = request_line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let (status, reply) = match (method, path) {
        ("GET", "/health") => ("200 OK", "ok".to_owned()),
        ("POST", "/cmd") => {
            let (tx, rx) = mpsc::channel();
            let body = String::from_utf8_lossy(&body).into_owned();
            if proxy.send_event(UserEvent::Automation(body, tx)).is_err() {
                (
                    "503 Service Unavailable",
                    "{\"ok\":false,\"error\":\"app closed\"}".to_owned(),
                )
            } else {
                match rx.recv_timeout(Duration::from_secs(120)) {
                    Ok(json) => ("200 OK", json),
                    Err(_) => (
                        "504 Gateway Timeout",
                        "{\"ok\":false,\"error\":\"timeout\"}".to_owned(),
                    ),
                }
            }
        }
        _ => ("404 Not Found", "not found".to_owned()),
    };
    let content_type = if reply.starts_with('{') {
        "application/json"
    } else {
        "text/plain"
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    )?;
    stream.flush()
}
