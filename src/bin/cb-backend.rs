fn main() {
    command_block::init_logging();
    let socket = match socket_name() {
        Ok(socket) => socket,
        Err(message) => {
            eprintln!("cb-backend: {message}");
            std::process::exit(2);
        }
    };
    if let Err(err) = command_block::backend::run(&socket) {
        tracing::error!(role = "backend", error = %err, "exit");
        eprintln!("cb-backend: {err}");
        std::process::exit(1);
    }
}

fn socket_name() -> Result<String, &'static str> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--socket" {
            return match args.next() {
                Some(name) if !name.is_empty() && !name.starts_with('-') => Ok(name),
                _ => Err("缺少 --socket 名称"),
            };
        }
    }
    Err("需要 --socket <名称>")
}
