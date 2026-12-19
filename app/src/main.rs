// Mecres Resource Monitor for Windows.
// Copyright (C) 2026 Mecres LLC. Licensed under the GNU AGPL 3.0.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    win::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Mecres Resource Monitor runs on Windows. Build and run it on a Windows machine.");
    std::process::exit(1);
}
