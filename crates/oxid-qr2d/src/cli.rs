//! Command-line mode: the same compiler and the same engines, without the IDE.
//!
//! ```text
//! oxid-qr2d export program.qr2 > program.qasm        # → readable OpenQASM 3
//! oxid-qr2d export --hardware program.qr2            # → the same, gate by gate
//! oxid-qr2d export --qr2 program.qasm                # → the way back, to `.qr2`
//! oxid-qr2d run program.qasm --shots 1000            # measurement histogram
//! oxid-qr2d run program.qr2 --amplitudes --seed 7    # final state (JSON)
//! ```
//!
//! Useful for automation, and above all for **checking** results against
//! other simulators (see `tools/compare_with_qiskit.py`).

use crate::session::{compile_options, engine_config, parse_backend, EngineSettings};
use qr2_engine::{create_backend, Machine};
use qr2_lang::{compile_with, export_qasm, export_qr2, export_readable, CompileEnv};
use serde_json::{json, Map, Value};
use std::sync::Arc;

pub const USAGE: &str = "\
usage:
  oxid-qr2d [--port N]                       opens the IDE at http://localhost:9000
  oxid-qr2d export <file> [options]          writes the program as readable OpenQASM 3
  oxid-qr2d run <file> [options]             runs it and prints the result as JSON
  oxid-qr2d qr2.inc                          writes the gates that exported programs include
  oxid-qr2d estimate <file> [options]        estimates the fault-tolerant resources (JSON)
  oxid-qr2d exercises [id]                   lists the exercises, or writes the starting code of one
  oxid-qr2d check <id> <file>                grades an answer; the exit code is 0 only if it is correct
  oxid-qr2d ibm-snapshot <device>            a practice copy of an IBM device (needs the account connected)
  oxid-qr2d --version

<file> can be .qr2 or OpenQASM (2.0 / 3.x).

options:
  --param name=value      injects a `param` / `input` (repeatable)
  --hardware              export: gate by gate, without loops, constants or subroutines (what Qiskit's own
                          importer and the devices take)
  --qr2                   export: the other way round, an OpenQASM program written in `.qr2`
  --backend name          auto, exact, metal, fp16, hybrid, mps, camps, clifford (default: the one that
                          the file asks for with a line `//! backend: name` at the top, or else exact)
  --seed N                measurement seed (default 1)
  --shots K               repeats K times (up to 100 million) and counts the classical results
  --amplitudes            includes the final state vector (up to 20 qubits; not with --shots)
  --fusion LEVEL          run: gate fusion: off, 1q, 2q, 4q (default: the backend's)
  --chi N                 run: largest bond of mps and camps, 1 to 512 (default 64). Their result includes
                          `fidelity`: the share of the state that survived the truncations (1 = exact)
  --threads N             run: number of compute threads (default: all cores)
  --timing                run: adds compile_ms and run_ms (simulation time) to the result
  --noise P1,P2,PR[,G]    run: noise per 1-qubit gate, per 2+ qubit gate and per readout (e.g. 0.01,0.02,0),
                          and optionally amplitude damping: probability that |1> decays during a gate
  --error-rate P          estimate: error per physical operation (default 1e-3)
  --budget E              estimate: tolerated total failure probability (default 1e-2)";

/// Each sampled run takes 16 bytes while it is computed.
const MAX_SHOTS: u64 = 100_000_000;

struct Args {
    file: String,
    params: Vec<(String, f64)>,
    backend: Option<String>,
    seed: u64,
    shots: Option<u64>,
    amplitudes: bool,
    error_rate: Option<f64>,
    noise: Option<[f64; 4]>,
    timing: bool,
    fusion: Option<String>,
    chi: Option<usize>,
    threads: Option<usize>,
    budget: Option<f64>,
    hardware: bool,
    qr2: bool,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args { file: String::new(), params: Vec::new(), backend: None, seed: 1, shots: None, amplitudes: false, error_rate: None, budget: None, noise: None, timing: false, fusion: None, chi: None, threads: None, hardware: false, qr2: false };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("`{name}` expects a value"));
        match arg.as_str() {
            "--param" => {
                let pair = value("--param")?;
                let parsed = pair.split_once('=').and_then(|(k, v)| Some((k.trim().to_string(), v.trim().parse::<f64>().ok()?)));
                out.params.push(parsed.ok_or_else(|| format!("`--param {pair}`: expected name=number"))?);
            }
            "--backend" => out.backend = Some(value("--backend")?),
            "--seed" => out.seed = value("--seed")?.parse().map_err(|_| "`--seed` expects an integer".to_string())?,
            "--shots" => out.shots = Some(value("--shots")?.parse().map_err(|_| "`--shots` expects an integer".to_string())?),
            "--amplitudes" => out.amplitudes = true,
            "--timing" => out.timing = true,
            "--hardware" => out.hardware = true,
            "--qr2" => out.qr2 = true,
            "--fusion" => out.fusion = Some(value("--fusion")?),
            "--chi" => out.chi = Some(value("--chi")?.parse().map_err(|_| "`--chi` expects an integer".to_string())?),
            "--threads" => out.threads = Some(value("--threads")?.parse().map_err(|_| "`--threads` expects an integer".to_string())?),
            "--noise" => {
                let text = value("--noise")?;
                out.noise = Some(crate::examples::noise_numbers(text.split(',')).ok_or_else(|| format!("`--noise {text}`: expected three or four comma-separated probabilities, from 0 to 1"))?);
            }
            "--error-rate" => out.error_rate = Some(value("--error-rate")?.parse().map_err(|_| "`--error-rate` expects a number".to_string())?),
            "--budget" => out.budget = Some(value("--budget")?.parse().map_err(|_| "`--budget` expects a number".to_string())?),
            flag if flag.starts_with("--") => return Err(format!("unknown option `{flag}`")),
            file if out.file.is_empty() => out.file = file.to_string(),
            extra => return Err(format!("unexpected argument: `{extra}`")),
        }
    }
    if out.file.is_empty() {
        return Err("missing program file".into());
    }
    if out.shots.is_some_and(|k| !(1..=MAX_SHOTS).contains(&k)) {
        return Err(format!("`--shots` must be between 1 and {MAX_SHOTS}"));
    }
    if out.threads.is_some_and(|n| !(1..=256).contains(&n)) {
        return Err("`--threads` must be between 1 and 256".into());
    }
    if out.chi.is_some_and(|n| !(1..=512).contains(&n)) {
        return Err("`--chi` must be between 1 and 512".into());
    }
    if out.shots.is_some() && out.amplitudes {
        return Err("`--amplitudes` shows the state after one run: it cannot be combined with `--shots`".into());
    }
    if out.error_rate.is_some_and(|p| !(p > 0.0 && p < 1.0)) || out.budget.is_some_and(|b| !(b > 0.0 && b < 1.0)) {
        return Err("`--error-rate` and `--budget` must be between 0 and 1".into());
    }
    Ok(out)
}

/// `exercises [id]`: the list by topic, or one exercise ready to be edited.
fn exercises(args: &[String]) -> Result<String, String> {
    if args.len() > 1 {
        return Err("usage: oxid-qr2d exercises [id]".into());
    }
    if let Some(id) = args.first() {
        let e = crate::exercises::find(id)?;
        return Ok(format!("// {}\n// {}\n\n{}", e.title, e.task, e.starter.trim_end()));
    }
    let mut out = String::new();
    let mut topic = String::new();
    for e in crate::exercises::all() {
        if e.topic != topic {
            out += &format!("{}{}\n", if topic.is_empty() { "" } else { "\n" }, e.topic);
            topic = e.topic;
        }
        out += &format!("  {:22} {}\n", e.id, e.title);
    }
    Ok(out.trim_end().into())
}

/// `check <id> <file>`: an answer that does not pass is an error, so that a
/// script (or the CI of a course) can use the exit code.
fn check(args: &[String]) -> Result<String, String> {
    let [id, file] = args else { return Err("usage: oxid-qr2d check <exercise id> <file>".into()) };
    let source = std::fs::read_to_string(file).map_err(|e| format!("could not read `{file}`: {e}"))?;
    let v = crate::exercises::check(id, &source)?;
    let text = std::iter::once(v.message.clone()).chain(v.details.iter().map(|d| format!("  {d}"))).collect::<Vec<_>>().join("\n");
    if v.passed { Ok(text) } else { Err(text) }
}

/// Runs a subcommand. Returns what goes to standard output.
pub fn run(command: &str, args: &[String]) -> Result<String, String> {
    match command {
        "exercises" => return exercises(args),
        "check" => return check(args),
        _ => {}
    }
    let args = parse(args)?;
    let source = std::fs::read_to_string(&args.file).map_err(|e| format!("could not read `{}`: {e}", args.file))?;
    // The `ui` panels are looked up next to the program.
    let dir = std::path::Path::new(&args.file).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let assets = |path: &str| std::fs::read_to_string(dir.join(path)).ok().or_else(|| crate::examples::panel_asset(path));
    let env = CompileEnv { params: &args.params, assets: Some(&assets) };
    let located = |d: qr2_lang::Diag| format!("{}:{}:{}: {}", args.file, d.line, d.col, d.msg);

    if command == "export" {
        if args.hardware && args.qr2 {
            return Err("choose one: `--hardware` writes OpenQASM and `--qr2` writes `.qr2`".into());
        }
        return if args.qr2 { export_qr2(&source, env).map(|r| r.text) } else if args.hardware { export_qasm(&source, env) } else { export_readable(&source, env).map(|r| r.text) }.map_err(located);
    }
    if command == "estimate" {
        let e = qr2_lang::estimate_resources(&source, env, crate::session::assumptions(args.error_rate, args.budget)).map_err(located)?;
        return Ok(crate::session::estimate_json(&e).to_string());
    }
    // Nobody steps through here: fusion can cross statements. The "2q"
    // level is the fastest one measured (see BENCHMARKS.md): it merges the
    // 1-qubit gates with their 2-qubit neighbors without building large matrices.
    let mut settings = EngineSettings { fusion: "2q".into(), fusion_global: true, ..EngineSettings::default() };
    if let Some(level) = &args.fusion {
        if !matches!(level.as_str(), "off" | "1q" | "2q" | "4q") {
            return Err(format!("`--fusion {level}`: expected off, 1q, 2q or 4q"));
        }
        settings.fusion = level.clone();
        settings.fusion_global = true;
    }
    settings.chi_max = args.chi.unwrap_or(0);
    if let Some(n) = args.threads {
        qr2_engine::set_threads(n);
    }
    // The thread pool is created only once per process: do not count it as simulation.
    qr2_engine::warm_up();
    if let Some([p1, p2, readout, damping]) = args.noise {
        (settings.noise_1q, settings.noise_2q, settings.noise_readout, settings.noise_damping) = (p1, p2, readout, damping);
    }
    // Like the IDE: a program can say in its header which simulator it is meant for.
    let backend = args.backend.clone().or_else(|| crate::examples::header(&source, "backend")).unwrap_or_else(|| "exact".into());
    // Here the rules decide alone: a script gives the same result everywhere.
    let auto = (backend == "auto").then(|| crate::auto::choose(&source, env, &settings, crate::system::default_guard_bytes(), false));
    let backend = auto.as_ref().map_or(backend, |c| c.backend.to_string());
    let kind = parse_backend(&backend).ok_or_else(|| format!("unknown backend `{backend}`"))?;
    if let Some(noise) = crate::session::noise_model(&settings) {
        noise.check_backend(kind).map_err(|e| e.0)?;
    }
    let t_compile = std::time::Instant::now();
    let program = Arc::new(compile_with(&source, &compile_options(kind, &settings), env).map_err(located)?);
    let compile_ms = t_compile.elapsed().as_secs_f64() * 1e3;
    let cregs = |clbits: u64| -> Value { program.cregs.iter().map(|r| (r.name.clone(), json!(program.creg_value(&r.name, clbits)))).collect::<Map<_, _>>().into() };

    let ram_budget = crate::system::default_guard_bytes();
    let needed = qr2_engine::estimate_bytes(kind, program.n_qubits, &engine_config(&settings));
    if needed > ram_budget {
        let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
        return Err(format!("{} qubits on `{}` need {:.1} GB of memory and the limit is {:.1} GB (75 % of this computer). Try `--backend fp16` (half the memory) or `--backend mps`", program.n_qubits, backend, gb(needed), gb(ram_budget)));
    }
    if args.amplitudes && program.n_qubits > 20 {
        return Err(format!("`--amplitudes` supports up to 20 qubits (the program has {})", program.n_qubits));
    }
    let approximate = matches!(kind, qr2_engine::BackendKind::Mps | qr2_engine::BackendKind::Camps);
    let mut result = json!({ "qubits": program.n_qubits, "ops": program.ops.len() });
    if let Some(choice) = &auto {
        result["backend"] = json!(choice.backend);
        result["backend_reason"] = json!(choice.why);
    }
    let t_run = std::time::Instant::now();
    match args.shots {
        Some(shots) => {
            // Histogram: key = classical bits as an integer (bit 0 = first declared bit).
            let report = qr2_engine::run_shots(&program, kind, &engine_config(&settings), crate::session::noise_model(&settings), args.seed, shots, args.threads.unwrap_or(0), ram_budget)
                .map_err(|e| e.to_string())?;
            if approximate {
                result["fidelity"] = json!(report.fidelity);
            }
            let counts = report.counts;
            if args.timing {
                result["run_ms"] = json!(t_run.elapsed().as_secs_f64() * 1e3);
            }
            result["shots"] = json!(shots);
            result["strategy"] = json!(report.strategy);
            result["threads"] = json!(report.threads);
            result["counts"] = counts.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>().into();
            result["layout"] = program.cregs.iter().map(|r| json!({"name": r.name, "start": r.start, "size": r.size})).collect();
        }
        None => {
            let backend = create_backend(kind, program.n_qubits, &engine_config(&settings)).map_err(|e| e.to_string())?;
            let mut machine = Machine::new(Arc::clone(&program), backend, Some(args.seed));
            machine.set_noise(crate::session::noise_model(&settings));
            let t_run = std::time::Instant::now();
            qr2_engine::sized_for(program.n_qubits, || machine.run_to_end()).map_err(|e| e.to_string())?;
            result["cregs"] = cregs(machine.clbits);
            if approximate {
                result["fidelity"] = json!(machine.backend.fidelity());
            }
            if !program.vars.is_empty() {
                result["vars"] = program.vars.iter().map(|v| (v.name.clone(), if v.array { json!(machine.vars[v.slot as usize..(v.slot + v.len) as usize]) } else { json!(machine.vars[v.slot as usize]) })).collect::<Map<_, _>>().into();
            }
            if args.timing {
                result["run_ms"] = json!(t_run.elapsed().as_secs_f64() * 1e3);
            }
            if args.amplitudes {
                // Basis index: qubit 0 (the first declared) is the least significant bit.
                result["amplitudes"] = (0..1u64 << program.n_qubits)
                    .map(|i| {
                        let a = machine.backend.amplitude(i);
                        json!([a.re, a.im])
                    })
                    .collect();
            }
        }
    }
    if args.timing {
        result["compile_ms"] = json!(compile_ms);
    }
    Ok(result.to_string())
}
