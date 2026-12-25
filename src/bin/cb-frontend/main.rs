// sherpa-onnx's static library is built against the static CRT.
#![allow(linker_messages)]
// Release builds do not open a console. Debug builds still log in the terminal.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod client;
mod dialog;
mod hotkey;
mod setting;
mod voice;

fn main() {
    command_block::init_logging();
    if let Err(err) = app::run(std::time::Instant::now()) {
        tracing::error!(role = "frontend", error = %err, "exit");
        eprintln!("cb-frontend: {err}");
        std::process::exit(1);
    }
}
