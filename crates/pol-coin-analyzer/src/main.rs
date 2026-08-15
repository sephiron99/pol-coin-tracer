//! pol-coin-analyzer — ledger·tracker 기능을 내장한 Windows GUI (winsafe)

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod app;

#[cfg(windows)]
fn main() {
    app::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("pol-coin-analyzer는 Windows 전용 GUI입니다.");
    eprintln!("Windows에서 빌드·실행하세요: cargo build --release -p pol-coin-analyzer");
    std::process::exit(1);
}
