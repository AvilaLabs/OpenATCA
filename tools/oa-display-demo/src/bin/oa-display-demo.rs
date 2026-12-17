//! The web demo: `oa-display-demo [--port N] [--period-ms N]`. Starts the engine's stream on a
//! Unix socket in a directory of its own, serves the page and its WebSocket on 127.0.0.1, and
//! steps the session one frame each period (default one second). Open the address it prints in a
//! browser; the page is a display of the stream, and what it enters and reports reaches the engine.

use oa_display_bridge::{serve, Notes, PAGE};
use oa_display_demo::engine::Engine;
use oa_display_kit_reference::synthetic_adaptation;
use oa_display_stream::Config;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() {
    let mut port = 8765u16;
    let mut period = Duration::from_secs(1);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (
            arg.as_str(),
            args.next().and_then(|v| v.parse::<u64>().ok()),
        ) {
            ("--port", Some(v)) => port = u16::try_from(v).unwrap_or(port),
            ("--period-ms", Some(v)) => period = Duration::from_millis(v.max(10)),
            _ => {
                eprintln!("usage: oa-display-demo [--port N] [--period-ms N]");
                std::process::exit(2);
            }
        }
    }
    if let Err(e) = run(port, period) {
        eprintln!("oa-display-demo: {e}");
        std::process::exit(1);
    }
}

fn run(port: u16, period: Duration) -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("oa-display-demo-{}", std::process::id()));
    std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let socket = dir.join("stream.sock");
    let mut engine = Engine::new(&socket, Config::default())?;
    let listener =
        TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("port {port}: {e}"))?;
    println!(
        "page of {} bytes at http://127.0.0.1:{port}/ ; stream at {}",
        PAGE.len(),
        socket.display()
    );
    let notes = Arc::new(Notes::default());
    let (for_bridge, socket_for_bridge) = (Arc::clone(&notes), socket.clone());
    let adaptation = Arc::new(synthetic_adaptation()?);
    std::thread::spawn(move || serve(&listener, &socket_for_bridge, &for_bridge, &adaptation));
    let mut next = Instant::now();
    loop {
        engine.tick()?;
        let until = next + period;
        // Between frames the engine takes what the displays send, so a report is read when it
        // comes and not at the next frame.
        while Instant::now() < until {
            for message in engine.pump() {
                notes.push(format!(
                    "{{\"t\":\"engine\",\"display\":{},\"what\":\"{:?}\",\"bytes\":{}}}",
                    message.display,
                    message.kind,
                    message.bytes.len()
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        next = until;
        let c = engine.report_counts();
        notes.push(format!(
            "{{\"t\":\"counts\",\"taken\":{},\"on_time\":{},\"late\":{},\"missed\":{}}}",
            c.taken,
            c.on_time,
            c.late,
            engine.missed()
        ));
    }
}
