//! What a device does not take is refused with something to do about it, and
//! what is advised works.

use oxid_qr2d::{ibm, ionq};

/// A program that is refused, and the same one after following the advice.
const CASES: &[(&str, &str, &str)] = &[
    ("more decisions than can be followed",
     "qreg q[21]; creg c[20]; creg d[1]; int ones = 0; h q; for k in 0..20 { measure q[k] -> c[k]; if (c[k] == 1) { ones = ones + 1; } } if (ones % 2 == 1) { x q[20]; } measure q[20] -> d[0];",
     "qreg q[21]; creg d[1]; h q; for k in 0..20 { cnot q[k], q[20]; } measure q[20] -> d[0];"),
    ("too many bits in one decision",
     "qreg q[13]; creg c[12]; creg d[1]; h q; for k in 0..12 { measure q[k] -> c[k]; } if (c > 2000) x q[12]; measure q[12] -> d[0];",
     "qreg q[13]; creg c[12]; creg d[1]; h q; for k in 0..12 { measure q[k] -> c[k]; } if (c[0] == 1 && c[1] == 1) x q[12]; measure q[12] -> d[0];"),
    ("more classical bits than a result has",
     "qreg q[13]; creg c[65]; h q; for k in 0..5 { for j in 0..13 { measure q[j] -> c[13 * k + j]; } }",
     "qreg q[13]; creg c[2]; h q; measure q[0] -> c[0]; measure q[1] -> c[1];"),
    ("more measurements than a result has",
     "qreg q[1]; creg c[1]; creg d[1]; int n = 0; for k in 0..70 { ry(0.3) q[0]; measure q[0] -> c[0]; } if (c[0] == 1) { n = n + 1; } if (n == 1) { x q[0]; } measure q[0] -> d[0];",
     "qreg q[1]; creg c[1]; creg d[1]; int n = 0; for k in 0..8 { ry(0.3) q[0]; measure q[0] -> c[0]; } if (c[0] == 1) { n = n + 1; } if (n == 1) { x q[0]; } measure q[0] -> d[0];"),
];

#[test]
fn a_refusal_says_what_to_change_and_it_works() {
    std::env::set_var("OXID_QR2_CONFIG_DIR", std::env::temp_dir().join(format!("oxid-qr2-refused-{}", std::process::id())));
    let with_example = |what: &str, why: &str| assert!(why.matches('`').count() >= 2, "{what}: no example in: {why}");
    let on_ibm = |src: &str| ibm::prepare(src, &[], "fake_kingston", false, true);
    let on_ionq = |src: &str| ionq::prepare(src, &[], "fake_forte");
    for (what, bad, good) in CASES {
        for (who, prepare) in [("IBM", &on_ibm as &dyn Fn(&str) -> Result<serde_json::Value, String>), ("IonQ", &on_ionq)] {
            with_example(what, &prepare(bad).map(|v| v["rewrites"].to_string()).expect_err(&format!("{what} on {who}")));
            assert!(prepare(good).is_ok(), "{what} on {who}: {:?}", prepare(good).err());
        }
    }
    // Too many qubits: how many there are, and where there are more.
    let wide = ionq::prepare("qreg q[30]; creg c[1]; h q; measure q[0] -> c[0];", &[], "fake_aria").unwrap_err();
    assert!(wide.contains("`qreg q[25];`") && wide.contains("choose fake_forte, with 36"), "{wide}");
    let wide = on_ibm("qreg q[157]; creg c[1]; h q; measure q[0] -> c[0];").unwrap_err();
    assert!(wide.contains("`qreg q[156];`"), "{wide}");
    // Expectation values do not take decisions, and measured counts do.
    let decides = "qreg q[2]; creg c[1]; h q[0]; measure q[0] -> c[0]; if (c[0] == 1) x q[1];";
    let values = ibm::prepare(decides, &[], "fake_kingston", true, true).unwrap_err();
    assert!(values.contains("Choose Measured counts") && on_ibm(decides).is_ok(), "{values}");
}

/// A loop without a limit that does not fit written out 8 times: the refusal
/// says with how many it does, which the dialog offers with a button.
#[test]
fn fewer_rounds_are_offered_when_they_fit() {
    let src = "qreg q[2]; creg c[3]; creg ok[1]; while (ok[0] == 0) { h q; measure q[0] -> c[0]; measure q[1] -> c[1]; if (c[0] == 1) x q[1]; if (c[1] == 1) h q[0]; measure q[0] -> ok[0]; }";
    let refused = ibm::prepare_with_ticket(src, &[], "fake_kingston", false, true, true, "", 8).unwrap_err();
    let times: usize = refused.split(qr2_lang::device::FEWER_ROUNDS).nth(1).and_then(|t| t.split_whitespace().next()).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{refused}"));
    assert!((2..8).contains(&times), "{refused}");
    let works = ibm::prepare_with_ticket(src, &[], "fake_kingston", false, true, true, "", times).unwrap();
    assert_eq!(works["cut_rounds"], times);
    assert!(ibm::prepare_with_ticket(src, &[], "fake_kingston", false, true, true, "", times + 1).is_err());
}
