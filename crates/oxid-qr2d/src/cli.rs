//! Modo línea de comandos: el mismo compilador y los mismos motores, sin IDE.
//!
//! ```text
//! oxid-qr2d export programa.qr2 > programa.qasm      # → OpenQASM 3 estándar
//! oxid-qr2d run programa.qasm --shots 1000           # histograma de mediciones
//! oxid-qr2d run programa.qr2 --amplitudes --seed 7   # estado final (JSON)
//! ```
//!
//! Sirve para automatizar, y sobre todo para **contrastar** resultados con
//! otros simuladores (ver `tools/validar_con_qiskit.py`).

use crate::session::{compile_options, engine_config, parse_backend, EngineSettings};
use qr2_engine::{create_backend, Machine};
use qr2_lang::{compile_with, export_qasm, CompileEnv};
use serde_json::{json, Map, Value};
use std::sync::Arc;

pub const USAGE: &str = "\
uso:
  oxid-qr2d [--port N]                       abre el IDE en http://localhost:9000
  oxid-qr2d export <archivo> [opciones]      escribe el programa como OpenQASM 3
  oxid-qr2d run <archivo> [opciones]         ejecuta e imprime el resultado en JSON
  oxid-qr2d estimate <archivo> [opciones]    estima los recursos tolerantes a fallos (JSON)

<archivo> puede ser .qr2 u OpenQASM (2.0 / 3.x).

opciones:
  --param nombre=valor    inyecta un `param` / `input` (repetible)
  --backend nombre        exact (por defecto), metal, fp16, hybrid, mps, camps, clifford
  --seed N                semilla de las mediciones (por defecto 1)
  --shots K               repite K veces y cuenta los resultados clásicos
  --amplitudes            incluye el vector de estado final (hasta 20 qubits)
  --fusion NIVEL          run: fusión de compuertas: off, 1q, 2q, 4q (por omisión, la del backend)
  --threads N             run: cantidad de hilos de cómputo (por omisión, todos los núcleos)
  --timing                run: agrega compile_ms y run_ms (tiempo de simulación) al resultado
  --noise P1,P2,PR        run: ruido por compuerta de 1 qubit, de 2+ y de lectura (p. ej. 0.01,0.02,0)
  --error-rate P          estimate: error por operación física (por defecto 1e-3)
  --budget E              estimate: probabilidad de fallo total tolerada (por defecto 1e-2)";

struct Args {
    file: String,
    params: Vec<(String, f64)>,
    backend: String,
    seed: u64,
    shots: Option<u64>,
    amplitudes: bool,
    error_rate: Option<f64>,
    noise: Option<[f64; 3]>,
    timing: bool,
    fusion: Option<String>,
    threads: Option<usize>,
    budget: Option<f64>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args { file: String::new(), params: Vec::new(), backend: "exact".into(), seed: 1, shots: None, amplitudes: false, error_rate: None, budget: None, noise: None, timing: false, fusion: None, threads: None };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("`{name}` espera un valor"));
        match arg.as_str() {
            "--param" => {
                let pair = value("--param")?;
                let parsed = pair.split_once('=').and_then(|(k, v)| Some((k.trim().to_string(), v.trim().parse::<f64>().ok()?)));
                out.params.push(parsed.ok_or_else(|| format!("`--param {pair}`: se esperaba nombre=número"))?);
            }
            "--backend" => out.backend = value("--backend")?,
            "--seed" => out.seed = value("--seed")?.parse().map_err(|_| "`--seed` espera un entero".to_string())?,
            "--shots" => out.shots = Some(value("--shots")?.parse().map_err(|_| "`--shots` espera un entero".to_string())?),
            "--amplitudes" => out.amplitudes = true,
            "--timing" => out.timing = true,
            "--fusion" => out.fusion = Some(value("--fusion")?),
            "--threads" => out.threads = Some(value("--threads")?.parse().map_err(|_| "`--threads` espera un entero".to_string())?),
            "--noise" => {
                let text = value("--noise")?;
                let v: Vec<f64> = text.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                out.noise = Some(<[f64; 3]>::try_from(v).map_err(|_| format!("`--noise {text}`: se esperaban tres números separados por comas"))?);
            }
            "--error-rate" => out.error_rate = Some(value("--error-rate")?.parse().map_err(|_| "`--error-rate` espera un número".to_string())?),
            "--budget" => out.budget = Some(value("--budget")?.parse().map_err(|_| "`--budget` espera un número".to_string())?),
            flag if flag.starts_with("--") => return Err(format!("opción desconocida `{flag}`")),
            file if out.file.is_empty() => out.file = file.to_string(),
            extra => return Err(format!("argumento de más: `{extra}`")),
        }
    }
    if out.file.is_empty() {
        return Err("falta el archivo del programa".into());
    }
    Ok(out)
}

/// Ejecuta `export`, `estimate` o `run`. Devuelve lo que va a la salida estándar.
pub fn run(command: &str, args: &[String]) -> Result<String, String> {
    let args = parse(args)?;
    let source = std::fs::read_to_string(&args.file).map_err(|e| format!("no se pudo leer `{}`: {e}", args.file))?;
    // Los paneles `ui` se buscan junto al programa.
    let dir = std::path::Path::new(&args.file).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let assets = |path: &str| std::fs::read_to_string(dir.join(path)).ok().or_else(|| crate::examples::panel_asset(path));
    let env = CompileEnv { params: &args.params, assets: Some(&assets) };
    let located = |d: qr2_lang::Diag| format!("{}:{}:{}: {}", args.file, d.line, d.col, d.msg);

    if command == "export" {
        return export_qasm(&source, env).map_err(located);
    }
    if command == "estimate" {
        let e = qr2_lang::estimate_resources(&source, env, crate::session::assumptions(args.error_rate, args.budget)).map_err(located)?;
        return Ok(crate::session::estimate_json(&e).to_string());
    }
    // Acá nadie avanza paso a paso: la fusión puede cruzar sentencias. El
    // nivel «2q» es el más rápido medido (ver BENCHMARKS.md): junta las
    // compuertas de 1 qubit con sus vecinas de 2 sin armar matrices grandes.
    let mut settings = EngineSettings { fusion: "2q".into(), fusion_global: true, ..EngineSettings::default() };
    if let Some(level) = &args.fusion {
        if !matches!(level.as_str(), "off" | "1q" | "2q" | "4q") {
            return Err(format!("`--fusion {level}`: se esperaba off, 1q, 2q o 4q"));
        }
        settings.fusion = level.clone();
        settings.fusion_global = true;
    }
    if let Some(n) = args.threads {
        qr2_engine::set_threads(n);
    }
    // El pool de hilos se crea una sola vez por proceso: que no cuente como simulación.
    qr2_engine::warm_up();
    if let Some([p1, p2, readout]) = args.noise {
        (settings.noise_1q, settings.noise_2q, settings.noise_readout) = (p1, p2, readout);
    }
    let kind = parse_backend(&args.backend).ok_or_else(|| format!("backend desconocido `{}`", args.backend))?;
    let t_compile = std::time::Instant::now();
    let program = Arc::new(compile_with(&source, &compile_options(kind, &settings), env).map_err(located)?);
    let compile_ms = t_compile.elapsed().as_secs_f64() * 1e3;
    let backend = create_backend(kind, program.n_qubits, &engine_config(&settings)).map_err(|e| e.to_string())?;
    let mut machine = Machine::new(Arc::clone(&program), backend, Some(args.seed));
    machine.set_noise(crate::session::noise_model(&settings));
    let cregs = |clbits: u64| -> Value { program.cregs.iter().map(|r| (r.name.clone(), json!(program.creg_value(&r.name, clbits)))).collect::<Map<_, _>>().into() };

    let ram_budget = crate::system::default_guard_bytes();
    let mut result = json!({ "qubits": program.n_qubits, "ops": program.ops.len() });
    let t_run = std::time::Instant::now();
    match args.shots {
        Some(shots) => {
            // Histograma: clave = bits clásicos como entero (bit 0 = primer bit declarado).
            let report = qr2_engine::run_shots(&program, kind, &engine_config(&settings), crate::session::noise_model(&settings), args.seed, shots, 0, ram_budget)
                .map_err(|e| e.to_string())?;
            let counts = report.counts;
            result["shots"] = json!(shots);
            result["strategy"] = json!(report.strategy);
            result["threads"] = json!(report.threads);
            result["counts"] = counts.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>().into();
            result["layout"] = program.cregs.iter().map(|r| json!({"name": r.name, "start": r.start, "size": r.size})).collect();
        }
        None => {
            qr2_engine::sized_for(program.n_qubits, || machine.run_to_end()).map_err(|e| e.to_string())?;
            result["cregs"] = cregs(machine.clbits);
            if !program.vars.is_empty() {
                result["vars"] = program.vars.iter().map(|v| (v.name.clone(), if v.array { json!(machine.vars[v.slot as usize..(v.slot + v.len) as usize]) } else { json!(machine.vars[v.slot as usize]) })).collect::<Map<_, _>>().into();
            }
        }
    }
    if args.timing {
        result["compile_ms"] = json!(compile_ms);
        result["run_ms"] = json!(t_run.elapsed().as_secs_f64() * 1e3);
    }
    if args.amplitudes {
        if program.n_qubits > 20 {
            return Err(format!("`--amplitudes` admite hasta 20 qubits (el programa tiene {})", program.n_qubits));
        }
        // Índice de base: el qubit 0 (el primero declarado) es el bit menos significativo.
        result["amplitudes"] = (0..1u64 << program.n_qubits)
            .map(|i| {
                let a = machine.backend.amplitude(i);
                json!([a.re, a.im])
            })
            .collect();
    }
    Ok(result.to_string())
}
