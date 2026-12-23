use std::net::SocketAddr;

#[tokio::main]
async fn main() {
    // Port: `--port N`, the PORT variable, or 9000 by default.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let port = match words[..] {
        [_, .., "--help" | "-h"] => return print(oxid_qr2d::cli::USAGE),
        // Subcommands without the IDE: `export` (→ OpenQASM 3), `run` (result as JSON)…
        [command @ ("export" | "run" | "estimate" | "exercises" | "check"), ..] => match oxid_qr2d::cli::run(command, &args[1..]) {
            Ok(text) => return print(&text),
            Err(msg) => fail(&msg),
        },
        // A practice copy of a real device, with the account connected in the IDE.
        ["qr2.inc"] => return print(qr2_lang::qasm::QR2_INC.trim_end()),
        ["ibm-snapshot", device] => match oxid_qr2d::ibm::snapshot(device) {
            Ok(text) => return print(&text),
            Err(msg) => fail(&msg),
        },
        ["--help" | "-h" | "help", ..] => return print(oxid_qr2d::cli::USAGE),
        ["--version" | "-V"] => return print(concat!("oxid-qr2d ", env!("CARGO_PKG_VERSION"))),
        [] => std::env::var("PORT").ok(),
        ["--port", port] => Some(port.to_string()),
        _ => fail(&format!("I do not understand `{}`. To run a program: oxid-qr2d run <file>\n\n{}", args.join(" "), oxid_qr2d::cli::USAGE)),
    };
    let port = match port {
        None => 9000,
        Some(text) => text.parse::<u16>().unwrap_or_else(|_| fail(&format!("the port must be a number from 0 to 65535, not `{text}`"))),
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Could not open {addr}: {e}  (try `--port 9001`)");
            std::process::exit(1);
        }
    };
    // Port 0 asks the system for a free one.
    let port = listener.local_addr().map_or(port, |a| a.port());
    println!("oxid-qr2d — quantum lab ready at  http://localhost:{port}");
    println!(
        "  simulation threads: {}   ·   default RAM Guard: {:.1} GB   ·   Metal GPU: {}",
        rayon_threads(),
        oxid_qr2d::system::default_guard_bytes() as f64 / (1u64 << 30) as f64,
        if qr2_engine::metal_available() { "yes" } else { "no" }
    );
    if let Err(e) = axum::serve(listener, oxid_qr2d::server::router()).await {
        eprintln!("server error: {e}");
    }
}

fn rayon_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

/// Like `println!`, but a reader that leaves early (`| head`) is not an error.
/// A full disk is one: the exit code has to say that the result is not there.
fn print(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    if let Err(e) = writeln!(out, "{text}").and_then(|()| out.flush()) {
        if e.kind() != std::io::ErrorKind::BrokenPipe {
            fail(&format!("could not write the result: {e}"));
        }
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("error: {msg}");
    std::process::exit(1);
}
