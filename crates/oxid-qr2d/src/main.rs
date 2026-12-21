use std::net::SocketAddr;

#[tokio::main]
async fn main() {
    // Puerto: `--port N`, variable PORT, o 9000 por defecto.
    let args: Vec<String> = std::env::args().collect();
    // Subcomandos sin IDE: `export` (→ OpenQASM 3) y `run` (resultado en JSON).
    match args.get(1).map(String::as_str) {
        Some(command @ ("export" | "run" | "estimate")) => match oxid_qr2d::cli::run(command, &args[2..]) {
            Ok(text) => return println!("{text}"),
            Err(msg) => {
                eprintln!("error: {msg}");
                std::process::exit(1);
            }
        },
        Some("--help" | "-h" | "help") => return println!("{}", oxid_qr2d::cli::USAGE),
        _ => {}
    }
    let port = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1).cloned())
        .or_else(|| std::env::var("PORT").ok())
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(9000);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("No se pudo abrir {addr}: {e}  (probá `--port 9001`)");
            std::process::exit(1);
        }
    };
    println!("oxid-qr2d — laboratorio cuántico listo en  http://localhost:{port}");
    println!(
        "  hilos de simulación: {}   ·   RAM Guard por defecto: {:.1} GB   ·   GPU Metal: {}",
        rayon_threads(),
        oxid_qr2d::system::default_guard_bytes() as f64 / (1u64 << 30) as f64,
        if qr2_engine::metal_available() { "sí" } else { "no" }
    );
    if let Err(e) = axum::serve(listener, oxid_qr2d::server::router()).await {
        eprintln!("error del servidor: {e}");
    }
}

fn rayon_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}
