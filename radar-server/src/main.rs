//! Entry point: settings from env/cfg.toml (see `settings`), then run until
//! stopped. Built into the Docker image for Unraid.

fn main() {
    let path = std::env::var("RADAR_CONFIG")
        .unwrap_or_else(|_| radar_server::settings::DEFAULT_CONFIG_PATH.into());
    let file = match std::fs::read_to_string(&path) {
        Ok(raw) => {
            eprintln!("config: {path}");
            Some(raw)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => fail(&format!("couldn't read {path}: {e}")),
    };
    let env = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    let (config, options) =
        radar_server::settings::resolve(file.as_deref(), &env).unwrap_or_else(|e| fail(&e));

    // A panic on any thread (the feed, a relay client) must take the whole
    // server down: a container that's up but deaf looks healthy in Unraid.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        std::process::exit(101);
    }));

    // `docker stop` sends SIGTERM; as PID 1 we must exit on it ourselves.
    ctrlc::set_handler(|| std::process::exit(0)).expect("signal handler");

    let running = radar_server::start(config, options).unwrap_or_else(|e| fail(&e));
    eprintln!(
        "vessel radar server\n  kindle:  http://{}/   (browser view at /)\n  relay:   ws://{}/ais  (for the ESP32: [source] uri)",
        running.http_addr, running.relay_addr
    );
    loop {
        std::thread::park();
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2);
}
