//! The whole cycle with IonQ against a stand-in on this computer: connect,
//! list, prepare, send, read the results, cancel and forget. No network.
//!
//! `data/ionq_backends.json` is what `GET /v0.4/backends` answered on
//! 2026-12-22 (that address needs no key). The other answers have the shapes of
//! docs.ionq.com, with invented identifiers.

use oxid_qr2d::ionq;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

const KEY: &str = "example-key-for-the-tests-only";
const NATIVE: &str = "7135ca98-176f-48c9-8616-8f53ec505028";
const MIDDLE: &str = "617a1f8b-59d4-435d-aa33-695433d7155e";
const WRONG: &str = "aa54e783-13d2-46e0-56b2-e6d29b7c8e0f";
const SWEEP: &str = "0e1f6c1a-7a1b-4c39-9b55-2c1c58a4a001";
const PAID: &str = "c4a2a3bb-54b1-4f0a-9d38-1f0d3a8f6a55";
const ARTIFACT: &str = "b1c4c1a9-2670-4fbd-8783-4b265474bd8f";

/// `(method and path, key, body)` of everything that was asked.
type Seen = Arc<Mutex<Vec<(String, String, Value)>>>;

fn answer(asked: &str, key: &str, body: &Value) -> (u16, Value) {
    if key != format!("apiKey {KEY}") {
        return (401, json!({"message": "Unauthorized", "statusCode": 401, "error": "Unauthorized"}));
    }
    let done = |id: &str, results: Value| json!({"id": id, "status": "completed", "backend": "simulator", "noise": {"model": "forte-1", "seed": 481516}, "failure": null, "results": results});
    let probabilities = json!({"ionq.result.probabilities.json.v2": {"id": ARTIFACT, "format": "ionq.result.probabilities.json.v2", "media_type": "application/json"}});
    (200, match asked {
        "GET /whoami" => json!({"key_id": "e060759f-4348-4767-a645-8c0301265791", "key_name": "My First Key"}),
        "GET /backends" => serde_json::from_str(include_str!("data/ionq_backends.json")).unwrap(),
        "GET /backends/qpu.forte-enterprise-1/characterizations/043c3fed-ee42-32a1-a49d-623fb67d8d3a" => json!({"fidelity": {"1q": {"median": 0.9998}, "2q": {"median": 0.994}, "spam": {"median": 0.9962}}}),
        _ if asked.starts_with("GET /jobs/estimate?backend=qpu.forte-1&") => {
            let dear = asked.contains("shots=700&");
            json!({"estimated_total_cost": if dear { 99.0 } else { 12.5 }, "estimated_unit": "usd", "estimated_execution_time": 2000, "current_predicted_queue_time": 3_600_000, "rate_card": {"id": "x", "rates": []}})
        }
        _ if asked == format!("GET /jobs/{PAID}/cost") => json!({"dry_run": false, "estimated_cost": {"unit": "usd", "value": 12.5}, "cost": {"unit": "usd", "value": 12.4}}),
        _ if asked == format!("GET /jobs/{PAID}") => json!({"id": PAID, "status": "completed", "backend": "qpu.forte-1", "failure": null, "results": probabilities}),
        _ if asked == format!("GET /jobs/{PAID}/results/probabilities") => json!({"0": 0.48, "2": 0.02, "3": 0.5}),
        // The circuits of a sweep, listed in another order than they were sent.
        _ if asked == format!("GET /jobs/{SWEEP}") => json!({"id": SWEEP, "status": "completed", "failure": null, "child_job_ids": ["child-c", "child-a", "child-b"], "results": {}}),
        "GET /jobs/child-a" => json!({"id": "child-a", "name": "0", "status": "completed"}),
        "GET /jobs/child-b" => json!({"id": "child-b", "name": "1", "status": "completed"}),
        "GET /jobs/child-c" => json!({"id": "child-c", "name": "2", "status": "completed"}),
        "GET /jobs/child-a/results/probabilities" => json!({"0": 1.0}),
        "GET /jobs/child-b/results/probabilities" => json!({"0": 0.5, "3": 0.5}),
        "GET /jobs/child-c/results/probabilities" => json!({"3": 1.0}),
        "POST /jobs" => {
            let id = match (body["type"].as_str(), body["shots"].as_u64()) {
                _ if body["backend"] == "qpu.forte-1" => PAID,
                (Some("ionq.multi-circuit.v1"), _) => SWEEP,
                (_, Some(13)) => WRONG,
                (Some("ionq.qasm3.v1"), _) => MIDDLE,
                _ => NATIVE,
            };
            json!({"id": id, "status": "submitted", "session_id": null})
        }
        _ if asked == format!("GET /jobs/{NATIVE}") => done(NATIVE, probabilities),
        _ if asked == format!("GET /jobs/{NATIVE}/results/probabilities") => json!({"0": 0.49, "1": 0.01, "3": 0.5}),
        _ if asked == format!("GET /jobs/{MIDDLE}") => done(MIDDLE, probabilities),
        _ if asked == format!("GET /jobs/{MIDDLE}/artifacts/{ARTIFACT}") => json!({"probabilities": {"registers": {"c": {"10": 0.5, "11": 0.5}, "output_all": {"0": 0.5, "1": 0.5}}}}),
        _ if asked == format!("GET /jobs/{WRONG}") => json!({"id": WRONG, "status": "failed", "failure": {"code": "SimulationTimeout", "message": "timeout"}, "results": null}),
        _ if asked == format!("PUT /jobs/{NATIVE}/status/cancel") => json!({"id": NATIVE, "status": "canceled"}),
        _ => return (404, json!({"error": "Not Found", "message": asked, "statusCode": 404})),
    })
}

fn stand_in(seen: Seen) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut reader = BufReader::new(stream.unwrap());
            let (mut line, mut key, mut size) = (String::new(), String::new(), 0);
            reader.read_line(&mut line).unwrap();
            let asked = line.rsplit_once(' ').map(|(asked, _)| asked.to_string()).unwrap_or_default();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                let Some((name, value)) = header.trim().split_once(": ") else { break };
                match name.to_lowercase().as_str() {
                    "authorization" => key = value.to_string(),
                    "content-length" => size = value.parse().unwrap(),
                    _ => {}
                }
            }
            let mut body = vec![0; size];
            reader.read_exact(&mut body).unwrap();
            let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let (code, value) = answer(&asked, &key, &body);
            seen.lock().unwrap().push((asked, key, body));
            let text = value.to_string();
            write!(reader.into_inner(), "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
        }
    });
    address
}

// One test: the settings folder and the address are variables of the process.
#[test]
fn the_whole_cycle_without_a_network() {
    let dir = std::env::temp_dir().join(format!("oxid-qr2-ionq-{}", std::process::id()));
    let seen: Seen = Default::default();
    std::env::set_var("OXID_QR2_CONFIG_DIR", &dir);
    std::env::set_var("OXID_QR2_IONQ_URL", stand_in(Arc::clone(&seen)));
    let bell = "qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c; // a comment";
    let kinds = |list: &Value, kind: &str| list["devices"].as_array().unwrap().iter().filter(|d| d["kind"] == kind).map(|d| d["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();

    // Without an account: the practice copies, and nothing leaves this computer.
    assert_eq!(ionq::status()["connected"], false);
    let list = ionq::devices().unwrap();
    assert_eq!((kinds(&list, "practice").len(), list["devices"].as_array().unwrap().len()), (2, 2));
    let local = ionq::submit(bell, &[], "fake_forte", 2000, "Bell", true, "a", 0).unwrap();
    assert!(local["model_fidelity"].as_f64().unwrap() > 0.97 && local["local"] == true && local["practice"] == true, "{local}");
    assert!(ionq::submit(bell, &[], "forte-1", 100, "Bell", false, "b", 0).unwrap_err().contains("Not connected"));
    assert!(seen.lock().unwrap().is_empty(), "practice must not use the network");

    // A wrong key is not stored; a good one is, for its owner only, and is never shown.
    assert!(ionq::connect("short").is_err());
    assert!(ionq::connect("a-key-that-ionq-does-not-know").unwrap_err().contains("did not accept"));
    assert!(!dir.join("ionq.json").exists());
    let account = ionq::connect(&format!(" {KEY}\n")).unwrap();
    assert_eq!((account["key_hint"].as_str(), account["key_name"].as_str()), (Some("only"), Some("My First Key")));
    assert!(!account.to_string().contains(KEY) && !ionq::status().to_string().contains(KEY));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.join("ionq.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }

    // The five simulators, and the machines that are not retired.
    let list = ionq::devices().unwrap();
    assert_eq!(kinds(&list, "simulator"), ["ideal", "forte-1", "forte-enterprise-1", "aria-1", "aria-2"]);
    assert_eq!(kinds(&list, "qpu"), ["qpu.forte-1", "qpu.forte-enterprise-1", "qpu.forte-enterprise-3"]);

    // Sent, finished and compared.
    let sent = ionq::submit(bell, &[], "forte-1", 1000, "My secret title", false, "c", 0).unwrap();
    assert_eq!((sent["status"].as_str(), sent["final"].as_bool(), sent["has_model"].as_bool()), (Some("Queued"), Some(false), Some(true)));
    // Asked to cancel, but it had finished already: its results still arrive,
    // and asking again does not take them away.
    let asked = ionq::cancel(NATIVE).unwrap();
    assert_eq!((asked["status"].as_str(), asked["final"].as_bool()), (Some("Cancelling"), Some(false)));
    let done = ionq::refresh(NATIVE).unwrap();
    assert_eq!((done["status"].as_str(), done["seed"].as_i64()), (Some("Completed"), Some(481516)));
    let row = |bits: &str| done["rows"].as_array().unwrap().iter().find(|r| r["bits"] == bits).unwrap()["device"].clone();
    // Key 1 is qubit 0, the bit on the right.
    assert_eq!((row("00"), row("01"), row("11")), (json!(490), json!(10), json!(500)));
    assert!(done["fidelity"].as_f64().unwrap() > 0.95 && done["model_vs_device"].as_f64().unwrap() > 0.95, "{done}");

    // Measured in the middle: the measurement goes to the end, with one more qubit.
    let small = "qreg q[1]; creg c[2]; x q[0]; measure q[0] -> c[1]; h q[0]; measure q[0] -> c[0];";
    let prep = ionq::prepare(small, &[], "aria-1").unwrap();
    assert_eq!((prep["mid_measurements"].as_bool(), prep["qubits"].as_u64(), prep["extra_qubits"].as_u64()), (Some(false), Some(2), Some(1)), "{prep}");
    assert!(prep["rewrites"][0].as_str().unwrap().contains("moved to the end"), "{prep}");
    // Without room for it, OpenQASM 3, and its results come from the artifact.
    let middle = &small.replace("q[1]", "q[25]");
    ionq::submit(middle, &[], "aria-1", 100, "t", false, "d", 0).unwrap();
    let done = ionq::refresh(MIDDLE).unwrap();
    assert_eq!(done["native"], false);
    let mut bits: Vec<&str> = done["rows"].as_array().unwrap().iter().filter(|r| r["device"] == 50).map(|r| r["bits"].as_str().unwrap()).collect();
    bits.sort();
    assert_eq!(bits, ["10", "11"], "c[1] was measured first and is 1: {done}");

    // The rates of Forte Enterprise 1 come from its characterization.
    let prep = ionq::prepare(bell, &[], "forte-enterprise-1").unwrap();
    assert!((prep["rates"]["two"].as_f64().unwrap() - 0.008).abs() < 1e-9, "{prep}");

    // A failure is explained, and a job can be cancelled and forgotten.
    ionq::submit(bell, &[], "ideal", 13, "t", false, "e", 0).unwrap();
    assert!(ionq::refresh(WRONG).unwrap()["error"].as_str().unwrap().contains("fewer qubits"));
    assert_eq!(ionq::cancel(NATIVE).unwrap()["status"], "Completed");
    assert!(ionq::cancel("unknown").is_err());
    assert_eq!(ionq::forget(NATIVE).as_array().unwrap().len(), 3);
    assert_eq!(ionq::jobs().as_array().unwrap().len(), 3);

    // A quantum computer: only with its price accepted, and with IonQ's answer to it.
    let accept = |value: f64, debias: bool| ionq::Paid { accepted: Some(ionq::Price { value, unit: "usd".into() }), debias };
    let pay = |shots: u64, paid: &ionq::Paid| ionq::submit_paid(bell, &[], "qpu.forte-1", shots, "My secret title", false, "f", 0, paid, None);
    let price = ionq::estimate("qpu.forte-1", 2, 1000, 5, 1, true).unwrap();
    assert_eq!((price["value"].as_f64(), price["unit"].as_str(), price["queue_seconds"].as_f64()), (Some(12.5), Some("usd"), Some(3600.0)));
    assert!(ionq::estimate("qpu.forte-enterprise-1", 2, 1000, 5, 1, true).unwrap_err().contains("no price"));
    let before = seen.lock().unwrap().iter().filter(|a| a.0 == "POST /jobs").count();
    assert!(ionq::submit(bell, &[], "qpu.forte-1", 1000, "t", false, "f", 0).unwrap_err().contains("accepted first"));
    assert!(pay(1000, &accept(12.0, false)).unwrap_err().contains("price changed"));
    assert!(pay(700, &accept(12.5, false)).unwrap_err().contains("99.00 usd"));
    assert!(pay(499, &accept(12.5, true)).unwrap_err().contains("500 shots"));
    assert_eq!(seen.lock().unwrap().iter().filter(|a| a.0 == "POST /jobs").count(), before, "a refused job must not leave");
    let sent = pay(1000, &accept(12.5, true)).unwrap();
    assert!(sent["qpu"] == true && sent["debiased"] == true && sent["estimated"]["value"] == 12.5, "{sent}");
    let done = ionq::refresh(PAID).unwrap();
    assert!(done["status"] == "Completed" && done["cost"]["value"] == 12.4 && done["fidelity"].as_f64().unwrap() > 0.95, "{done}");
    let asked = seen.lock().unwrap().clone();
    let body = &asked.iter().rfind(|a| a.0 == "POST /jobs").unwrap().2;
    assert!(body["backend"] == "qpu.forte-1" && body["noise"].is_null() && body["settings"]["error_mitigation"]["debiasing"] == true && !body.to_string().contains("secret"), "{body}");
    ionq::forget(PAID);

    // A sweep: one job, a circuit per value, and each result with its value.
    let turned = "param theta = 1; qreg q[2]; creg c[2]; ry(theta) q[0]; cnot q[0], q[1]; measure q -> c;";
    let values = vec![0.0, std::f64::consts::FRAC_PI_2, std::f64::consts::PI];
    let swept = |backend: &str, local: bool, paid: &ionq::Paid| ionq::submit_paid(turned, &[], backend, 1000, "My secret title", local, "g", 0, paid, Some(("theta".into(), values.clone())));
    assert!(swept("qpu.forte-1", false, &accept(12.5, false)).unwrap_err().contains("one value at a time"));
    let here = swept("fake_forte", true, &Default::default()).unwrap();
    let ones = |j: &Value, k: usize, kind: &str| j["sweep"]["points"][k]["rows"].as_array().unwrap().iter().find(|r| r["bits"] == "11").map_or(0, |r| r[kind].as_u64().unwrap());
    assert!(ones(&here, 0, "model") < 20 && (400..600).contains(&ones(&here, 1, "model")) && ones(&here, 2, "model") > 950, "{here}");
    let sent = swept("forte-1", false, &Default::default()).unwrap();
    assert!(sent["sweep"]["points"].as_array().unwrap().len() == 3 && sent["has_counts"] == false, "{sent}");
    let done = ionq::refresh(SWEEP).unwrap();
    assert_eq!((ones(&done, 0, "device"), ones(&done, 1, "device"), ones(&done, 2, "device")), (0, 500, 1000), "{done}");
    let asked = seen.lock().unwrap().clone();
    let body = &asked.iter().rfind(|a| a.0 == "POST /jobs").unwrap().2;
    let circuits = body["input"]["circuits"].as_array().unwrap();
    assert_eq!((circuits.len(), circuits[2]["name"].as_str(), body["input"]["gateset"].as_str(), body["noise"]["model"].as_str()), (3, Some("2"), Some("native"), Some("forte-1")), "{body}");
    ionq::forget(SWEEP);

    // What left this computer: no source, no title, and only that one to a machine.
    let asked = seen.lock().unwrap().clone();
    let bodies: Vec<&Value> = asked.iter().filter(|a| a.0 == "POST /jobs" && a.2["backend"] != "qpu.forte-1").map(|a| &a.2).collect();
    assert_eq!(bodies.len(), 4);
    for body in bodies {
        assert_eq!(body["backend"], "simulator");
        assert!(!body.to_string().contains("secret") && !body.to_string().contains("comment"), "{body}");
    }
    assert_eq!(ionq::disconnect()["connected"], false);
    assert!(!dir.join("ionq.json").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
