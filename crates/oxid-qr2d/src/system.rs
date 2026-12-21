//! Datos de la máquina anfitriona para el panel de configuración del motor.

use serde_json::{json, Value};
use std::process::Command;
use std::sync::OnceLock;

/// RAM física en bytes (sin dependencias: `sysctl` en macOS, `/proc` en Linux).
pub fn ram_bytes() -> u64 {
    static RAM: OnceLock<u64> = OnceLock::new();
    *RAM.get_or_init(|| {
        let sysctl = || {
            let out = Command::new("sysctl").args(["-n", "hw.memsize"]).output().ok()?;
            String::from_utf8(out.stdout).ok()?.trim().parse::<u64>().ok()
        };
        let proc_meminfo = || {
            let text = std::fs::read_to_string("/proc/meminfo").ok()?;
            let kb = text.lines().find(|l| l.starts_with("MemTotal:"))?.split_whitespace().nth(1)?.parse::<u64>().ok()?;
            Some(kb * 1024)
        };
        // Si no se puede averiguar, un valor conservador.
        sysctl().or_else(proc_meminfo).unwrap_or(8 << 30)
    })
}

/// Tope por defecto del "RAM Guard": 75 % de la RAM física, para dejarle
/// lugar al sistema y no entrar en swap (que hunde el ancho de banda).
pub fn default_guard_bytes() -> u64 {
    ram_bytes() / 4 * 3
}

pub fn info() -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "ram_bytes": ram_bytes(),
        "ram_guard_bytes": default_guard_bytes(),
        "cores": std::thread::available_parallelism().map_or(1, |n| n.get()),
        "metal": qr2_engine::metal_available(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
    })
}
