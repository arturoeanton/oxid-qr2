//! Circuits too large to keep the whole state are simulated with noise too.

use oxid_qr2d::{ibm, ionq};

fn ghz(n: usize) -> String {
    format!("qreg q[{n}]; creg c[2]; h q[0]; for k in 0..{} {{ cnot q[k], q[k+1]; }} measure q[0] -> c[0]; measure q[{}] -> c[1];", n - 1, n - 1)
}

/// The two ends of a chain of entangled qubits, in a program that fits in the
/// whole state and in one that does not: each step of the chain costs about the same.
#[test]
fn noise_beyond_the_whole_state() {
    std::env::set_var("OXID_QR2_CONFIG_DIR", std::env::temp_dir().join(format!("oxid-qr2-large-{}", std::process::id())));
    let on_ibm = |n: usize| ibm::submit_with_ticket(&ghz(n), &[], "fake_kingston", 2000, 60, Default::default(), "t", true, "large-a", "", None, 0).unwrap();
    let on_ionq = |n: usize| ionq::submit(&ghz(n), &[], "fake_forte", 2000, "t", true, "large-b", 0).unwrap();
    for (small, large) in [(on_ibm(12), on_ibm(30)), (on_ionq(12), on_ionq(30))] {
        assert_eq!((small["approximate"].is_null(), large["approximate"]["runs"].as_u64()), (true, Some(2000)), "{large}");
        assert!(large["approximate"]["kept"].as_f64().unwrap() > 0.999, "{large}");
        // Where the two ends do not agree, there was an error on the way.
        let odd = |j: &serde_json::Value| j["rows"].as_array().unwrap().iter().filter(|r| r["bits"] == "01" || r["bits"] == "10").map(|r| r["model"].as_f64().unwrap()).sum::<f64>() / 2000.0;
        let (a, b) = (odd(&small), odd(&large));
        // (with many more runs the ratio is 4.8 on the IBM copy and 2.4 on the IonQ one).
        assert!(b > 1.2 * a && b < 8.0 * a, "errors in a chain of 12: {a}, of 30: {b}");
        let agreement = large["model_fidelity"].as_f64().unwrap();
        assert!((0.6..1.0).contains(&agreement), "{agreement}");
    }
    // Every run is different: no figure of agreement.
    let all = "qreg q[30]; creg c[30]; h q; measure q -> c;";
    let job = ionq::submit(all, &[], "fake_forte", 500, "t", true, "large-c", 0).unwrap();
    assert!(job["too_spread"] == true && job["model_fidelity"].is_null() && job["has_ideal"] == true, "{job}");
}
