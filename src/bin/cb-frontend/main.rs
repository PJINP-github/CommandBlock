mod app;
mod client;
mod hotkey;

fn main() {
    command_block::init_logging();
    if let Err(err) = app::run(std::time::Instant::now()) {
        tracing::error!(role = "frontend", error = %err, "exit");
        eprintln!("cb-frontend: {err}");
        std::process::exit(1);
    }
}
