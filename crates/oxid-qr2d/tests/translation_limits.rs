//! Large programs and remote devices: they are estimated at once, never fill
//! the memory of the computer, and their translation can be followed and
//! stopped. Nothing is sent anywhere: everything is done for practice copies.
//!
//! These tests live in their own process, because one of them looks at how
//! much memory the process uses.

use oxid_qr2d::{examples, ibm, ionq, work};
use std::time::{Duration, Instant};

/// One at a time: another test's translation must not count as this one's memory.
static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn vault() -> String {
    examples::all().into_iter().find(|l| l.id == "11_rsa_vault").unwrap().source
}

/// The parameters of the vault for a key.
fn key(n: f64) -> Vec<(String, f64)> {
    vec![("N".into(), n), ("a".into(), 2.0)]
}

/// Memory of this process, in MB.
fn memory() -> f64 {
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().unwrap() / 1024.0
}

/// How long an estimate may take; without optimizations everything is slower.
fn at_once(start: Instant) {
    let most = if cfg!(debug_assertions) { 15.0 } else { 1.0 };
    assert!(start.elapsed().as_secs_f64() < most, "it took {:?}", start.elapsed());
}

/// Shor for a 22-bit key: tens of GB if it were translated.
#[test]
fn a_huge_program_is_refused_at_once_and_takes_no_memory() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let source = vault();
    let before = memory();
    for anyway in [false, true] {
        let start = Instant::now();
        let answer = ibm::prepare_with_ticket(&source, &key(3_734_001.0), "fake_kingston", false, true, anyway, "", 0).unwrap();
        at_once(start);
        assert!(answer["held"] == true && answer["qasm"].is_null(), "{answer}");
        assert!(answer["too_long"].as_str().unwrap().contains("memory of this computer"), "{answer}");
        assert_eq!(answer["estimate"]["noise"], true);
        assert_eq!(answer["params"][0]["value"], 3_734_001.0, "the dialog can still change the data");
    }
    let start = Instant::now();
    assert!(ionq::prepare(&source, &key(3_734_001.0), "fake_forte").unwrap_err().contains("needs 47 qubits"));
    let refused = ibm::submit_with_ticket(&source, &key(3_734_001.0), "fake_kingston", 100, 30, Default::default(), "t", true, "huge", "", None, 0).unwrap_err();
    assert!(refused.contains("at most 1,000,000 are translated"), "{refused}");
    at_once(start);
    let grown = memory() - before;
    assert!(grown < 400.0, "the process grew {grown:.0} MB");
}

/// The limit is on what a job adds up to, not on each of its circuits.
#[test]
fn a_sweep_is_limited_as_a_whole() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let source = "param theta = 0.5; qreg q[2]; creg c[2]; for i in 0..60000 { ry(theta) q[0]; } cnot q[0], q[1]; measure q -> c;";
    let sweep = Some(("theta".to_string(), (0..25).map(f64::from).collect()));
    let refused = ibm::submit_with_ticket(source, &[], "fake_kingston", 100, 30, Default::default(), "t", true, "long-sweep", "", sweep, 0).unwrap_err();
    assert!(refused.contains("These 25 circuits") && refused.contains("fewer values"), "{refused}");
}

/// When the answer would be noise and translating is long, it asks first; then
/// it can be followed, and stopped.
#[test]
fn a_long_translation_asks_first_and_can_be_stopped() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let source = vault();
    let start = Instant::now();
    let answer = ibm::prepare_with_ticket(&source, &key(8633.0), "fake_kingston", false, true, false, "", 0).unwrap();
    at_once(start);
    assert!(answer["held"] == true && answer["too_long"].is_null(), "{answer}");
    let estimate = &answer["estimate"];
    assert!(estimate["two_qubit_gates"].as_u64().unwrap() > 500_000 && (1_000..5_000).contains(&estimate["useful_limit"].as_u64().unwrap()), "{estimate}");

    let (outcome, seen) = std::thread::scope(|scope| {
        let translating = scope.spawn(|| ibm::prepare_with_ticket(&source, &key(8633.0), "fake_kingston", false, true, true, "vault", 0));
        let mut seen = false;
        // As soon as the native circuit is being written, enough.
        for _ in 0..6000 {
            let p = work::progress("vault");
            if p["stage"] == "writing" && p["fraction"].as_f64().unwrap_or(0.0) > 0.0 {
                seen = true;
                break;
            }
            if translating.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let asked = Instant::now();
        ibm::stop("vault").unwrap();
        let outcome = translating.join().unwrap();
        assert!(asked.elapsed() < Duration::from_secs(5), "it stopped after {:?}", asked.elapsed());
        (outcome, seen)
    });
    assert!(seen, "the progress was never seen");
    assert_eq!(outcome.unwrap_err(), "The translation was stopped.");
    assert!(work::progress("vault").is_null());
}

/// Small programs go straight through, warned or not.
#[test]
fn small_programs_are_translated_without_asking() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let bell = "qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;";
    let on_ibm = ibm::prepare_with_ticket(bell, &[], "fake_kingston", false, true, false, "", 0).unwrap();
    let on_ionq = ionq::prepare_with_ticket(bell, &[], "fake_forte", false, "", 0).unwrap();
    for (answer, circuit) in [(&on_ibm, "qasm"), (&on_ionq, "circuit")] {
        assert!(answer["held"].is_null() && answer[circuit].is_string() && answer["two_qubit_gates"] == 1, "{answer}");
        assert!(answer["estimate"]["noise"] == false && answer["estimate"]["survival"].as_f64().unwrap() > 0.9, "{answer}");
    }
    // Shor for 15 takes a moment: it is translated, and the dialog warns.
    let shor = examples::all().into_iter().find(|l| l.id == "07_shor_n15_pure_gates").unwrap().source;
    let answer = ibm::prepare_with_ticket(&shor, &[], "fake_kingston", false, true, false, "", 0).unwrap();
    assert!(answer["held"].is_null() && answer["qasm"].is_string() && answer["estimate"]["noise"] == true, "{}", answer["estimate"]);
}
