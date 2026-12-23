//! Which lessons can be sent to each provider, and whether what is sent keeps
//! the lesson's ideal result. Every lesson is translated for the practice
//! copies `fake_kingston` (IBM) and `fake_forte` (IonQ), without sending
//! anything. To print the tables:
//!
//! ```text
//! ALL_LESSONS=1 cargo test --release -p oxid-qr2d --test lessons_on_devices -- --nocapture
//! cargo test --release -p oxid-qr2d --test lessons_on_devices -- --ignored --nocapture
//! ```
//!
//! Without `ALL_LESSONS=1`, lesson 11 is not translated for IBM (see
//! [`SLOW_ON_IBM`]). The second line also simulates each lesson on both practice copies, with
//! their noise (it takes a few minutes).

use oxid_qr2d::{examples, exercises, ibm, ionq};
use qr2_lang::device::{decides, defer, measure_everything, measures_a_bit_twice, unroll, ForDevice};
use qr2_lang::{compile_with, CompileEnv, CompileOptions, Fusion, Program};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Does the lesson's header (`//! devices:`) say it fits this provider? The IDE
/// marks the lessons with it, so the survey below checks it against the translators.
fn goes_to(lesson: &examples::Example, provider: &str) -> bool {
    lesson.devices.iter().any(|d| d == provider)
}

/// Its translation for an IBM chip is long without optimizations (14-bit Shor:
/// more than two million two-qubit gates): it goes to IBM, but it is checked
/// only when asked, with `ALL_LESSONS=1`.
const SLOW_ON_IBM: &str = "11_rsa_vault";

fn short(error: &str) -> String {
    let first = error.split(". ").next().unwrap_or(error);
    first.chars().take(110).collect()
}

#[test]
fn lessons_on_practice_copies() {
    let mut rows = Vec::new();
    let (mut on_ibm, mut on_ionq) = (0, 0);
    let lessons = examples::all();
    for lesson in &lessons {
        if lesson.id == SLOW_ON_IBM && std::env::var_os("ALL_LESSONS").is_none() {
            rows.push(format!("| {} | (skipped: ALL_LESSONS=1 to include it) | |", lesson.id));
            continue;
        }
        let ibm = ibm::prepare(&lesson.source, &[], "fake_kingston", false, true);
        let ionq = ionq::prepare(&lesson.source, &[], "fake_forte");
        on_ibm += ibm.is_ok() as usize;
        on_ionq += ionq.is_ok() as usize;
        for (r, marked, who) in [(&ibm, goes_to(lesson, "ibm"), "IBM"), (&ionq, goes_to(lesson, "ionq"), "IonQ")] {
            match r {
                Ok(_) => assert!(marked, "{} now goes to {who}: change its `//! devices:`", lesson.id),
                Err(e) => {
                    assert!(!marked, "{} no longer goes to {who}: {e}", lesson.id);
                    assert!(e.contains("qubits"), "{} is left out of {who} for something other than its size: {e}", lesson.id);
                }
            }
        }
        let cell = |r: &Result<serde_json::Value, String>| match r {
            Ok(v) if v["rewrites"].as_array().is_some_and(|a| !a.is_empty()) => format!("yes, rewritten (+{} qubits)", v["extra_qubits"]),
            Ok(_) => "yes".to_string(),
            Err(e) => format!("no: {}", short(e)),
        };
        rows.push(format!("| {} | {} | {} |", lesson.id, cell(&ibm), cell(&ionq)));
    }
    println!("| Lesson | IBM fake_kingston | IonQ fake_forte |\n|---|---|---|\n{}", rows.join("\n"));
    println!("IBM {on_ibm}/{n}, IonQ {on_ionq}/{n}", n = lessons.len());
}

/// What each lesson and each solution of an exercise does on both practice copies, kept in
/// `docs/DEVICES.md`: this test fails when it is not what the file says. To write it again:
///
/// ```text
/// UPDATE_DEVICES=1 ALL_LESSONS=1 cargo test --release -p oxid-qr2d --test lessons_on_devices table_of
/// ```
#[test]
fn table_of_what_runs_on_each_device() {
    let update = std::env::var_os("UPDATE_DEVICES").is_some();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/DEVICES.md");
    let kept = std::fs::read_to_string(path).unwrap_or_default();
    let mut programs: Vec<(String, String)> = examples::all().into_iter().map(|l| (l.id, l.source)).collect();
    let lessons = programs.len();
    programs.extend(exercises::all().into_iter().map(|e| (e.id, e.solution)));
    let cell = |r: Result<serde_json::Value, String>| match r {
        Ok(v) => match v["rewrites"].as_array() {
            Some(a) if !a.is_empty() => {
                let what = |t: &str| [("measures nothing", "measured at the end"), ("`while`", "loops written out"), ("`int`", "`int` worked out"), ("its own bit", "one bit per measurement"), ("became controlled gates", "decisions as controlled gates"), ("moved to the end", "measurements moved to the end")]
                    .iter().find(|(piece, _)| t.contains(piece)).map_or_else(|| panic!("a new kind of rewrite: {t}"), |(_, name)| *name);
                let extra = v["extra_qubits"].as_u64().unwrap_or(0);
                format!("yes: {}{}", a.iter().filter_map(|t| t.as_str()).map(what).collect::<Vec<_>>().join(", "), if extra > 0 { format!(" (+{extra} qubit{})", if extra == 1 { "" } else { "s" }) } else { String::new() })
            }
            _ => "yes".into(),
        },
        Err(e) => format!("**no**: {}", short(&e)),
    };
    let mut rows = Vec::new();
    for (id, source) in &programs {
        let slow = id == SLOW_ON_IBM && std::env::var_os("ALL_LESSONS").is_none();
        let row = match kept.lines().find(|l| slow && l.starts_with(&format!("| {id} |"))) {
            Some(before) => before.to_string(),
            None => format!("| {id} | {} | {} |", cell(ibm::prepare(source, &[], "fake_kingston", false, true)), cell(ionq::prepare(source, &[], "fake_forte"))),
        };
        rows.push(row);
    }
    let yes = |rows: &[String], column: usize| rows.iter().filter(|r| r.split(" | ").nth(column).is_some_and(|c| c.starts_with("yes"))).count();
    let (l, e) = rows.split_at(lessons);
    let head = "| | IBM `fake_kingston` | IonQ `fake_forte` |\n|---|---|---|";
    let text = format!(
        "# What runs on each device\n\nEvery lesson as it is written, and the solution of every exercise, translated for the two practice copies. Nothing is sent.\n\n{head}\n| Lessons | {} of {n} | {} of {n} |\n| Exercises | {} of {m} | {} of {m} |\n\n## Lessons\n\n{head}\n{}\n\n## Exercises\n\n{head}\n{}\n\nWritten by `UPDATE_DEVICES=1 ALL_LESSONS=1 cargo test --release -p oxid-qr2d --test lessons_on_devices table_of`; the tests check that it is still true.\n",
        yes(l, 1), yes(l, 2), yes(e, 1), yes(e, 2), l.join("\n"), e.join("\n"), n = l.len(), m = e.len(),
    );
    if update {
        std::fs::write(path, &text).unwrap();
        return;
    }
    for (now, before) in text.lines().zip(kept.lines()) {
        assert_eq!(now, before, "docs/DEVICES.md is not up to date (see how to write it again above this test)");
    }
    assert_eq!(text.len(), kept.len());
}

/// The program compiled as the dialog compiles it for a device.
fn for_hardware(source: &str) -> Program {
    let panel = |_: &str| Some("<!-- not sent -->".to_string());
    let options = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 127, ..CompileOptions::exact() };
    let mut program = compile_with(source, &options, CompileEnv { params: &[], assets: Some(&panel) }).unwrap();
    measure_everything(&mut program);
    program
}

/// Exact up to 22 qubits; beyond, with matrix product states (the circuits
/// that keep measured values in many qubits entangle few of them at a time).
fn counts(program: &Program, shots: u64, seed: u64) -> BTreeMap<u64, u64> {
    let kind = if program.n_qubits <= 22 { qr2_engine::BackendKind::ExactSoa } else { qr2_engine::BackendKind::Mps };
    qr2_engine::run_shots(&Arc::new(program.clone()), kind, &qr2_engine::EngineConfig::default(), None, seed, shots, 0, 1 << 31).unwrap().counts
}

fn spread(want: &BTreeMap<u64, u64>, got: &BTreeMap<u64, u64>, shots: u64) -> f64 {
    let keys: BTreeSet<u64> = want.keys().chain(got.keys()).copied().collect();
    keys.iter().map(|k| (*want.get(k).unwrap_or(&0) as f64 - *got.get(k).unwrap_or(&0) as f64).abs()).sum::<f64>() / (2.0 * shots as f64)
}

/// The rewritten circuit of every lesson that needs one, simulated without
/// noise and read back, gives the lesson's own distribution.
#[test]
fn rewritten_lessons_keep_their_ideal_result() {
    let shots = 3000;
    let mut rows = Vec::new();
    for lesson in examples::all() {
        if !goes_to(&lesson, "ionq") {
            continue;
        }
        let program = for_hardware(&lesson.source);
        if !(decides(&program) || measures_a_bit_twice(&program)) {
            continue;
        }
        let want = counts(&program, shots, 3);
        // How far two samples of the lesson itself already are: with many
        // outcomes, a few thousand runs leave some distance even with no change.
        let own = spread(&want, &counts(&program, shots, 5), shots);
        let allowed = (2.0 * own).max(0.05);
        let read = |fd: &ForDevice| {
            let mut out = BTreeMap::new();
            // Another seed: the same distribution, not the same draws.
            for (bits, n) in counts(&fd.program, shots, 4) {
                *out.entry(fd.readout.program_bits(bits)).or_insert(0) += n;
            }
            out
        };
        let unrolled = unroll(&program).unwrap_or_else(|e| panic!("{}: {e}", lesson.id));
        let d1 = spread(&want, &read(&unrolled), shots);
        assert!(d1 < allowed, "{}: written out, the distribution moves by {d1} (the lesson against itself: {own})", lesson.id);
        let deferred = defer(unrolled).unwrap();
        let d2 = spread(&want, &read(&deferred), shots);
        assert!(d2 < allowed, "{}: with controlled gates, the distribution moves by {d2} (the lesson against itself: {own})", lesson.id);
        rows.push(format!("| {} | {own:.3} | {d1:.3} | {d2:.3} | {} |", lesson.id, deferred.extra_qubits));
    }
    println!("| Lesson | Distance, lesson against itself | Written out | Controlled gates | Qubits added |\n|---|---|---|---|---|\n{}", rows.join("\n"));
}

/// Each lesson simulated on both practice copies, with their noise: the ideal
/// result kept with the job is the lesson's own, and the model agrees with it
/// as far as the noise lets it.
#[test]
#[ignore = "a few minutes: run it by hand"]
fn lessons_on_practice_copies_with_noise() {
    let dir = std::env::temp_dir().join(format!("oxid-qr2-lessons-{}", std::process::id()));
    std::env::set_var("OXID_QR2_CONFIG_DIR", &dir);
    let mut rows = Vec::new();
    for lesson in examples::all() {
        let agreement = |job: Result<serde_json::Value, String>| match job {
            Ok(j) => j["model_fidelity"].as_f64().map_or("no model".to_string(), |f| format!("{:.1} %", 100.0 * f)),
            Err(e) => format!("no: {}", short(&e)),
        };
        let ibm = if !goes_to(&lesson, "ibm") { "-".into() } else {
            agreement(ibm::submit_with_ticket(&lesson.source, &[], "fake_kingston", 1000, 60, Default::default(), &lesson.id, true, "t-ibm", "", None, 0))
        };
        let ionq = if !goes_to(&lesson, "ionq") { "-".into() } else {
            agreement(ionq::submit(&lesson.source, &[], "fake_forte", 1000, &lesson.id, true, "t-ionq", 0))
        };
        rows.push(format!("| {} | {ibm} | {ionq} |", lesson.id));
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("Model with noise against the ideal result:\n| Lesson | fake_kingston | fake_forte |\n|---|---|---|\n{}", rows.join("\n"));
}
