//! Repo automation. Run via the `cargo xtask` alias (see `.cargo/config.toml`).
//!
//! `cargo xtask check` — fmt, clippy, tests (nextest if installed) and cargo-deny.

use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check") => check(),
        _ => {
            eprintln!("usage: cargo xtask check");
            ExitCode::FAILURE
        }
    }
}

fn check() -> ExitCode {
    let mut steps: Vec<(&str, Vec<&str>)> = vec![
        ("fmt", vec!["fmt", "--all", "--check"]),
        (
            "clippy",
            vec![
                "clippy",
                "--workspace",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
        ),
    ];
    steps.push(if has_subcommand("nextest") {
        (
            "test",
            vec!["nextest", "run", "--workspace", "--no-tests=pass"],
        )
    } else {
        ("test", vec!["test", "--workspace"])
    });
    if has_subcommand("deny") {
        steps.push(("deny", vec!["deny", "check"]));
    } else {
        eprintln!("xtask: cargo-deny not installed, skipping licence/advisory check");
    }

    for (name, args) in steps {
        eprintln!("xtask: {name}");
        let ok = cargo().args(&args).status().is_ok_and(|s| s.success());
        if !ok {
            eprintln!("xtask: {name} FAILED");
            return ExitCode::FAILURE;
        }
    }
    eprintln!("xtask: all checks passed");
    ExitCode::SUCCESS
}

fn cargo() -> Command {
    Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
}

fn has_subcommand(name: &str) -> bool {
    cargo()
        .args([name, "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
}
