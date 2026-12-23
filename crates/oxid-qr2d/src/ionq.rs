//! Bridge to **IonQ Quantum Cloud**: send a program to IonQ's simulators,
//! with or without the noise of its machines, and bring back the results.
//!
//! ## Where the credential lives
//! The API key is stored in `~/.config/oxid-qr2/ionq.json` with permissions
//! `600`, outside any repository, like IBM's (see [`crate::ibm`]). No response
//! of this module returns it: the IDE only sees its last four characters.
//!
//! ## What is sent to IonQ
//! The translated circuit, the noise model and the number of shots. No source
//! code, no comments, no titles.
//!
//! ## Quantum computers cost money
//! A job for a simulator says `"backend": "simulator"`, whatever the page asks
//! for ([`job_body`]). For a quantum computer everything is ready: translation,
//! IonQ's own price, a confirmation, its error mitigation, the results. Sending
//! is turned off ([`SENDS_TO_QPUS`]). Where it is on, a job leaves only with a
//! price that the user accepted, asked for again right before sending.
//!
//! ## Native gates, and when not
//! IonQ takes standard gates, which its compiler rewrites and optimizes, or
//! native ones, which run as they are. This module sends native gates
//! ([`qr2_lang::ion`]): the noise model here then simulates exactly the circuit
//! that runs there, and the comparison between the two means something. The
//! price is that IonQ's optimizer does not take part. The native format can
//! only measure at the end, so a program that measures and goes on is sent as
//! OpenQASM 3 with standard gates.
//!
//! ## API (v0.4, docs.ionq.com)
//! `Authorization: apiKey …`; `GET /whoami` checks a key, `GET /backends`
//! lists, `POST /jobs` sends, `GET /jobs/{id}` asks, `PUT
//! /jobs/{id}/status/cancel` cancels, `GET /jobs/estimate`
//! gives a price and `GET /jobs/{id}/cost` what was charged. Probabilities come from
//! `/jobs/{id}/results/probabilities` (native) or from the artifact
//! `ionq.result.probabilities.json.v2` (OpenQASM). A sweep is one job
//! with several circuits, each with a job of its own below it (`child_job_ids`).
//! There is no time limit per job to ask for, and the API does not say which
//! machines a plan includes.
//!
//! ## The noise model here
//! The one IonQ documents: a depolarizing channel after each gate, with one
//! rate for one-qubit gates and one for two-qubit gates (see [`Rates`]).

use crate::ibm::{agent, bit_string, compile_for_hardware, rewrite_json, config_dir, ideal_counts, is_final, less_exact, iso_now, job_json as common_json, locked, read_private, tail, write_private, local_id, still_cancelling, sweep_params, trim_jobs, Sweep, SweepPoint, TOO_MANY_BITS, JobRecord};
use qr2_lang::watch::Stage;
use crate::work::{self, fits, with_ticket, Approximate, Errors, Work};
use qr2_lang::device::{decides, defer, defer_all, goes_on_after_measuring, measure_everything, measures_a_bit_twice, unroll_up_to, ForDevice, Readout};
use qr2_lang::ion::{to_ions_watched, Entangler, IonCircuit, Native};
use qr2_lang::{OpKind, Program};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

const API: &str = "https://api.ionq.co/v0.4";
const PROBABILITIES: &str = "ionq.result.probabilities.json.v2";
const STOPPED: &str = "Stopped. Nothing was sent to IonQ.";

/// Rates of the depolarizing channels, as IonQ defines them: after a one-qubit
/// gate the qubit is replaced by a random one with probability `one`, and after
/// a two-qubit gate the pair with probability `two`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    pub one: f64,
    pub two: f64,
    /// Probability of reading a qubit wrong. IonQ's published model has none.
    #[serde(default)]
    pub readout: f64,
}

/// One of IonQ's simulators, or a practice copy simulated here.
struct Machine {
    name: &'static str,
    about: &'static str,
    qubits: usize,
    entangler: Entangler,
    /// Published in docs.ionq.com, "Simulation with Noise Models".
    rates: Option<Rates>,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// IonQ's own, free.
    Simulator,
    /// Simulated on this computer.
    Practice,
    /// A quantum computer: it costs money.
    Qpu,
}

/// Does this version send programs to IonQ's quantum computers? Everything is
/// ready for it (translation, price, confirmation, results), but it has only
/// been tried against a stand-in. See `docs/NIGHT_NOTES.md`.
const SENDS_TO_QPUS: bool = false;

/// The stand-in of the tests is on this same computer, and costs nothing.
fn sends_to_qpus() -> bool {
    SENDS_TO_QPUS || base_url() != API
}

const ARIA_1: Rates = Rates { one: 0.0005, two: 0.0133, readout: 0.0 };
const ARIA_2: Rates = Rates { one: 0.000_657_333_333_333_333_2, two: 0.018_56, readout: 0.0 };
/// Since September 2025 IonQ's own Forte model is another, not documented yet.
const FORTE_1: Rates = Rates { one: 0.000_266_666_666_666_666_7, two: 0.004_949_333_333_333_333, readout: 0.0 };

const MACHINES: [Machine; 9] = [
    Machine { name: "ideal", about: "exact", qubits: 29, entangler: Entangler::Zz, rates: None, kind: Kind::Simulator },
    Machine { name: "forte-1", about: "noisy", qubits: 29, entangler: Entangler::Zz, rates: Some(FORTE_1), kind: Kind::Simulator },
    Machine { name: "forte-enterprise-1", about: "noisy", qubits: 29, entangler: Entangler::Zz, rates: None, kind: Kind::Simulator },
    Machine { name: "aria-1", about: "machine retired", qubits: 25, entangler: Entangler::Ms, rates: Some(ARIA_1), kind: Kind::Simulator },
    Machine { name: "aria-2", about: "machine retired", qubits: 25, entangler: Entangler::Ms, rates: Some(ARIA_2), kind: Kind::Simulator },
    Machine { name: "fake_forte", about: "copy of Forte 1", qubits: 36, entangler: Entangler::Zz, rates: Some(FORTE_1), kind: Kind::Practice },
    Machine { name: "fake_aria", about: "copy of Aria 1", qubits: 25, entangler: Entangler::Ms, rates: Some(ARIA_1), kind: Kind::Practice },
    Machine { name: "qpu.forte-1", about: "trapped ions", qubits: 36, entangler: Entangler::Zz, rates: Some(FORTE_1), kind: Kind::Qpu },
    Machine { name: "qpu.forte-enterprise-1", about: "trapped ions", qubits: 36, entangler: Entangler::Zz, rates: None, kind: Kind::Qpu },
];

fn machine(backend: &str) -> Result<&'static Machine, String> {
    MACHINES.iter().find(|m| m.name == backend).ok_or_else(|| if backend.starts_with("qpu.") {
        format!("This version does not know {backend}. Choose qpu.forte-1 or qpu.forte-enterprise-1, or the simulator forte-1.")
    } else {
        format!("`{backend}` is not one of IonQ's devices. Choose one from the list, for example forte-1.")
    })
}

#[derive(Clone, Serialize, Deserialize)]
struct Credentials {
    api_key: String,
    #[serde(default)]
    key_name: String,
}

/// A job sent to IonQ, or simulated here: what every job keeps, and what is IonQ's.
#[derive(Clone, Serialize, Deserialize)]
struct Job {
    #[serde(flatten)]
    common: JobRecord,
    /// `(qubit, classical bit)` of each measurement: what the results are read with.
    measured: Vec<(u32, u32)>,
    /// Sent in native gates (otherwise, OpenQASM 3).
    native: bool,
    #[serde(default)]
    rates: Option<Rates>,
    #[serde(default)]
    one_qubit_gates: usize,
    /// The seed of IonQ's noise, to repeat the job exactly.
    #[serde(default)]
    seed: Option<i64>,
    /// The price accepted, and the one IonQ charged; only on a quantum computer.
    #[serde(default)]
    estimated: Option<Price>,
    #[serde(default)]
    cost: Option<Price>,
    #[serde(default)]
    debiased: bool,
}

// ───────────────────────────── On disk ─────────────────────────────

static STORE: Mutex<()> = Mutex::new(());

fn load_credentials() -> Option<Credentials> {
    let text = std::fs::read_to_string(config_dir().join("ionq.json")).ok()?;
    serde_json::from_str(&text).ok().filter(|c: &Credentials| !c.api_key.is_empty())
}

fn credentials() -> Result<Credentials, String> {
    load_credentials().ok_or_else(|| "Not connected to IonQ. Connect an account, or use a practice copy.".to_string())
}

fn load_jobs() -> Vec<Job> {
    let list: Vec<Value> = read_private("ionq_jobs.json");
    list.into_iter().filter_map(|job| serde_json::from_value(job).ok()).collect()
}

fn save_jobs(jobs: &[Job]) -> Result<(), String> {
    write_private("ionq_jobs.json", &serde_json::to_string(jobs).map_err(|e| e.to_string())?)
}

fn update_job(id: &str, change: impl FnOnce(&mut Job)) -> Result<Value, String> {
    let _guard = locked(&STORE);
    let mut jobs = load_jobs();
    let job = jobs.iter_mut().find(|j| j.common.id == id).ok_or("That job is not in the local history.")?;
    change(job);
    let out = job_json(job);
    let _ = save_jobs(&jobs);
    Ok(out)
}

// ─────────────────────────────── HTTP ───────────────────────────────

/// IonQ's address. The tests put a stand-in on this same computer: any other
/// address is ignored, because the key travels with every request.
fn base_url() -> String {
    std::env::var("OXID_QR2_IONQ_URL").ok().filter(|u| u.strip_prefix("http://127.0.0.1:").is_some_and(|port| port.parse::<u16>().is_ok())).unwrap_or_else(|| API.into())
}

fn api(creds: &Credentials, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let request = agent().request(method, &format!("{}{path}", base_url())).set("Authorization", &format!("apiKey {}", creds.api_key)).set("Accept", "application/json");
    let response = match body {
        Some(b) => request.send_json(b.clone()),
        None => request.call(),
    };
    match response {
        Ok(r) => {
            let text = r.into_string().map_err(|e| format!("Unreadable answer from IonQ: {e}"))?;
            if text.trim().is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|e| format!("Unreadable answer from IonQ: {e}")) }
        }
        Err(ureq::Error::Status(code, r)) => Err(explain_http(code, &r.into_string().unwrap_or_default())),
        Err(e) => Err(format!("Could not reach IonQ: {e}")),
    }
}

/// `{"error", "message", "statusCode"}` in plain words.
fn explain_http(code: u16, body: &str) -> String {
    let message = serde_json::from_str::<Value>(body).ok().and_then(|v| v["message"].as_str().map(str::to_string)).unwrap_or_default();
    match code {
        401 => "IonQ did not accept the API key: it may be mistyped or revoked. Create a new one in IonQ Quantum Cloud, then Disconnect and connect again.".into(),
        403 => "This API key is not allowed to do that. Check the permissions of its project in IonQ Quantum Cloud.".into(),
        404 => "IonQ does not have that job any more, or it belongs to another project. Remove it from the list.".into(),
        429 => "Too many requests in a short time. Wait a minute and try again.".into(),
        500..=599 => "IonQ is having trouble right now. Nothing was lost: try again in a few minutes.".into(),
        _ if message.is_empty() => format!("IonQ answered with an error ({code}) and no explanation."),
        _ => format!("IonQ reported: {message}"),
    }
}

/// The `failure` of a job in plain words, with IonQ's code when it is not a known one.
fn explain_failure(failure: &Value) -> String {
    let (code, message) = (failure["code"].as_str().unwrap_or(""), failure["message"].as_str().unwrap_or("").trim());
    let known = match code {
        "NotEnoughQubits" => "The program needs more qubits than this simulator has.",
        "TooManyShots" => "Too many shots for this simulator. Use fewer.",
        "TooManyGates" | "QuantumCircuitComplexityError" => "The circuit is too long for IonQ's limits. Use a shorter program or fewer qubits.",
        "SimulationTimeout" | "TooLongPredictedExecutionTime" => "The simulation takes longer than IonQ allows. Use fewer qubits or fewer shots.",
        "QuotaExhaustedError" => "IonQ says the credit of this account or project is used up. Check it in IonQ Quantum Cloud.",
        "ContractExpiredError" => "IonQ says the contract of this account has expired. Check it in IonQ Quantum Cloud.",
        "SystemCancel" => "IonQ's staff cancelled the job. Send it again.",
        // Seen on 2026-12-22 with every program that measures in the middle on `forte-1`, also the
        // example of IonQ's documentation; the same programs ran on `ideal`.
        "SimulationError" => "IonQ's simulator could not run this circuit, and IonQ gives no reason. Its noisy simulators fail like this with programs that measure in the middle: use `ideal`, or Simulate here first. Otherwise, try again in a few minutes.",
        "InternalError" | "UnknownBillingError" => "Something failed at IonQ, not in your program. Try again in a few minutes.",
        "" if message.is_empty() => "IonQ reported a failure without an explanation.",
        _ => return format!("IonQ reported: {message} ({code})"),
    };
    known.into()
}

// ─────────────────────────── Account and devices ───────────────────────────

fn describe(creds: Option<&Credentials>) -> Value {
    let stored_in = config_dir().join("ionq.json").display().to_string();
    match creds {
        Some(c) => json!({"connected": true, "key_hint": tail(&c.api_key, 4), "key_name": c.key_name, "stored_in": stored_in}),
        None => json!({"connected": false, "stored_in": stored_in}),
    }
}

pub fn status() -> Value {
    describe(load_credentials().as_ref())
}

/// Tests the key against IonQ and saves it only if it works.
pub fn connect(api_key: &str) -> Result<Value, String> {
    let api_key = api_key.trim();
    if api_key.len() < 16 || !api_key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("That does not look like an IonQ API key: it is longer and has no spaces. Copy it again from IonQ Quantum Cloud.".into());
    }
    let mut creds = Credentials { api_key: api_key.into(), key_name: String::new() };
    let who = api(&creds, "GET", "/whoami", None)?;
    creds.key_name = who["key_name"].as_str().unwrap_or("").chars().take(60).collect();
    write_private("ionq.json", &serde_json::to_string_pretty(&creds).map_err(|e| e.to_string())?)?;
    Ok(describe(Some(&creds)))
}

/// Forgets the key (the job history stays).
pub fn disconnect() -> Value {
    let _ = std::fs::remove_file(config_dir().join("ionq.json"));
    status()
}

/// The simulators, the practice copies and, to be seen, the quantum computers.
pub fn devices() -> Result<Value, String> {
    let Ok(creds) = credentials() else { return Ok(json!({"devices": listing(&json!([]))})) };
    Ok(json!({"devices": listing(&api(&creds, "GET", "/backends", None)?)}))
}

fn listing(backends: &Value) -> Vec<Value> {
    let empty = Vec::new();
    let backends = backends.as_array().unwrap_or(&empty);
    let simulator = backends.iter().find(|b| b["backend"] == "simulator");
    let offered = |m: &Machine| match simulator {
        None => m.kind == Kind::Practice,
        // Only what IonQ says it has, when it says it.
        Some(s) => m.kind == Kind::Practice || s["noise_models"].as_array().is_none_or(|list| list.iter().any(|x| x == m.name)),
    };
    let mut out: Vec<Value> = MACHINES.iter().filter(|m| m.kind != Kind::Qpu && offered(m)).map(|m| {
        let status = if m.kind == Kind::Practice { "practice" } else { simulator.and_then(|s| s["status"].as_str()).unwrap_or("unknown") };
        json!({"name": m.name, "about": m.about, "kind": if m.kind == Kind::Practice { "practice" } else { "simulator" }, "qubits": m.qubits, "online": m.kind == Kind::Practice || status == "available", "status": status, "rates": m.rates})
    }).collect();
    out.extend(backends.iter().filter(|b| b["backend"].as_str().is_some_and(|n| n.starts_with("qpu.")) && b["status"] != "retired").map(|b| {
        let known = MACHINES.iter().find(|m| b["backend"] == m.name);
        // `online`: it can be chosen. A program for it can be prepared while it is being serviced.
        json!({"name": b["backend"], "about": known.map(|m| m.about), "kind": "qpu", "qubits": b["qubits"], "rates": known.and_then(|m| m.rates), "online": known.is_some(), "available": b["status"] == "available", "sends": sends_to_qpus(), "status": b["status"], "degraded": b["degraded"], "queue_seconds": b["average_queue_time"].as_f64().map(|ms| ms / 1000.0)})
    }));
    out
}

/// Forte Enterprise 1 has no published rates: they are worked out from the
/// machine's own characterization, when this key may read it.
static MEASURED: Mutex<Option<Rates>> = Mutex::new(None);

fn rates_of(machine: &Machine) -> Option<Rates> {
    if machine.rates.is_some() || machine.name == "ideal" {
        return machine.rates;
    }
    if let Some(known) = *MEASURED.lock().unwrap_or_else(|e| e.into_inner()) {
        return Some(known);
    }
    let creds = credentials().ok()?;
    let qpu = format!("qpu.{}", machine.name.trim_start_matches("qpu."));
    let list = api(&creds, "GET", "/backends", None).ok()?;
    let id = list.as_array()?.iter().find(|b| b["backend"] == qpu.as_str())?["characterization_id"].as_str().filter(|id| plain_id(id))?.to_string();
    let rates = rates_from(&api(&creds, "GET", &format!("/backends/{qpu}/characterizations/{id}"), None).ok()?)?;
    *MEASURED.lock().unwrap_or_else(|e| e.into_inner()) = Some(rates);
    Some(rates)
}

/// From median fidelities to the rates of the channels. For a depolarizing
/// channel with rate r, the average fidelity is 1 - r/2 with one qubit and
/// 1 - 3r/4 with two.
fn rates_from(characterization: &Value) -> Option<Rates> {
    let error = |what: &str| characterization["fidelity"][what]["median"].as_f64().filter(|f| (0.5..=1.0).contains(f)).map(|f| 1.0 - f);
    Some(Rates { one: 2.0 * error("1q")?, two: error("2q")? * 4.0 / 3.0, readout: error("spam")? })
}

/// Identifiers go in addresses: only letters, digits and hyphens.
fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

// ───────────────────────── Prepare and simulate ─────────────────────────

/// The program as it is written (its registers), what IonQ receives, and how
/// its results are read back.
struct Translated {
    program: Program,
    sent: Program,
    notes: Vec<String>,
    rewrite: Option<ForDevice>,
    ions: IonCircuit,
}

impl Translated {
    fn readout(&self) -> Option<&Readout> {
        self.rewrite.as_ref().map(|r| &r.readout)
    }
}

/// Its measurements moved to the end, which IonQ's noisy simulators need (they
/// fail with one in the middle) and which leaves the circuit in native gates.
/// Each measured qubit that goes on being used takes one more: without room
/// for them the program stays as it is, for the simulators that can run it. A
/// practice copy only runs here, where measuring in the middle is no problem:
/// there the room is what this computer simulates.
fn at_the_end(unrolled: ForDevice, machine: &Machine) -> ForDevice {
    let room = if machine.kind == Kind::Practice { machine.qubits.min(work::WHOLE_QUBITS) } else { machine.qubits };
    match defer_all(unrolled.clone()) {
        Ok(d) if d.program.n_qubits <= room => d,
        _ => unrolled,
    }
}

/// What to do with a program that does not fit in `machine`.
fn smaller(machine: &Machine) -> String {
    let most = MACHINES.iter().filter(|m| m.kind == machine.kind).map(|m| m.qubits).max().unwrap_or(0);
    let other = MACHINES.iter().find(|m| m.kind == machine.kind && m.name != "ideal" && m.qubits == most && most > machine.qubits);
    format!(" Make its registers smaller, for example `qreg q[{}];`{}.", machine.qubits, other.map_or(String::new(), |m| format!(", or choose {}, with {most}", m.name)))
}

/// IonQ decides nothing while the circuit runs and keeps one result per bit:
/// such a program is rewritten (`qr2_lang::device`) with the same ideal result.
fn translate(source: &str, params: &[(String, f64)], machine: &Machine, work: &Work) -> Result<Translated, String> {
    let mut program = compile_for_hardware(source, params)?;
    let notes: Vec<String> = measure_everything(&mut program).into_iter().collect();
    if program.n_clbits > 64 {
        return Err(TOO_MANY_BITS.into());
    }
    if program.n_qubits > machine.qubits {
        return Err(format!("The program needs {} qubits and {} has {}.{}", program.n_qubits, machine.name, machine.qubits, smaller(machine)));
    }
    let rewrite = if decides(&program) || measures_a_bit_twice(&program) {
        let unrolled = unroll_up_to(&program, work.rounds)?;
        let decides = unrolled.program.ops.iter().any(|o| o.cond.is_some());
        let whole = at_the_end(unrolled.clone(), machine);
        Some(if decides && whole.program.ops.iter().any(|o| o.cond.is_some()) { defer(unrolled)? } else { whole })
    } else if goes_on_after_measuring(&program) {
        Some(at_the_end(unroll_up_to(&program, work.rounds)?, machine)).filter(|r| !r.notes.is_empty())
    } else {
        None
    };
    let sent = rewrite.as_ref().map_or_else(|| program.clone(), |r| r.program.clone());
    if sent.n_qubits > machine.qubits {
        return Err(format!("Written without decisions, the program needs {} qubits ({} of them keep measured values) and {} has {}. Each measured qubit that is used again needs one more: measure at the end where you can, or repeat the loops fewer times, for example `for k in 0..4`.", sent.n_qubits, sent.n_qubits - program.n_qubits, machine.name, machine.qubits));
    }
    work.check()?;
    let ions = to_ions_watched(&sent, machine.entangler, &work.watch)?;
    Ok(Translated { program, sent, notes, rewrite, ions })
}

/// IonQ's circuit in the `native` gateset. It carries no measurements: IonQ
/// reads every qubit at the end. At `most` so many gates, for a part of it.
fn native_input(ions: &IonCircuit, most: usize) -> Value {
    let turns = |x: f64| (x * 1e12).round() / 1e12 + 0.0;
    let gates: Vec<Value> = ions.gates.iter().take(most).filter_map(|g| Some(match g {
        Native::Gpi { q, phase } => json!({"gate": "gpi", "target": q, "phase": turns(*phase)}),
        Native::Gpi2 { q, phase } => json!({"gate": "gpi2", "target": q, "phase": turns(*phase)}),
        Native::Zz { a, b, angle } => json!({"gate": "zz", "targets": [a, b], "angle": turns(*angle)}),
        Native::Ms { a, b, phases, angle } => json!({"gate": "ms", "targets": [a, b], "phases": phases.map(turns), "angle": turns(*angle)}),
        Native::Measure { .. } => return None,
    })).collect();
    json!({"gateset": "native", "qubits": ions.n_qubits, "circuit": gates})
}

/// What is posted to IonQ for one job. A quantum computer has no noise model
/// to choose, and it is the only one with error mitigation.
fn job_body(machine: &Machine, ions: &IonCircuit, shots: u64, debias: bool) -> Value {
    let (kind, input) = if ions.mid_measurements { ("ionq.qasm3.v1", json!({"data": ions.qasm3()})) } else { ("ionq.circuit.v1", native_input(ions, usize::MAX)) };
    if machine.kind == Kind::Qpu {
        return json!({"type": kind, "backend": machine.name, "settings": {"error_mitigation": {"debiasing": debias}}, "shots": shots, "input": input});
    }
    json!({"type": kind, "backend": "simulator", "noise": {"model": machine.name}, "shots": shots, "input": input})
}

/// A sweep in one job (`ionq.multi-circuit.v1`): a circuit per value, all in
/// native gates. Each carries its number as its name, to know whose result is whose.
fn sweep_body(machine: &Machine, circuits: &[IonCircuit], shots: u64) -> Value {
    let qubits = circuits.iter().map(|c| c.n_qubits).max().unwrap_or(1);
    let circuits: Vec<Value> = circuits.iter().enumerate().map(|(k, c)| {
        let input = native_input(c, usize::MAX);
        json!({"name": k.to_string(), "qubits": input["qubits"], "circuit": input["circuit"]})
    }).collect();
    json!({"type": "ionq.multi-circuit.v1", "backend": "simulator", "noise": {"model": machine.name}, "shots": shots, "input": {"gateset": "native", "qubits": qubits, "circuits": circuits}})
}

/// The fewest shots with which IonQ can debias.
const DEBIAS_SHOTS: u64 = 500;

/// What a job on a quantum computer would cost, as IonQ says it for this
/// account (`GET /jobs/estimate`). It publishes no prices to work it out here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub value: f64,
    /// `usd` or `credit`.
    pub unit: String,
}

fn price_of(value: &Value) -> Option<Price> {
    let unit = value["unit"].as_str()?.chars().filter(char::is_ascii_alphabetic).take(12).collect();
    Some(Price { value: value["value"].as_f64().filter(|v| v.is_finite() && *v >= 0.0)?, unit })
}

/// Asks IonQ for the price, the time and the queue of a circuit of that size.
/// It only asks: no job is made. Without a price, nothing can be sent.
pub fn estimate(backend: &str, qubits: u64, shots: u64, one: u64, two: u64, debias: bool) -> Result<Value, String> {
    let machine = machine(backend)?;
    if machine.kind != Kind::Qpu {
        return Ok(json!({"value": 0.0, "unit": "usd"}));
    }
    let path = format!("/jobs/estimate?backend={}&type=ionq.circuit.v1&qubits={qubits}&shots={shots}&1q_gates={one}&2q_gates={two}&error_mitigation={debias}", machine.name);
    let answer = api(&credentials()?, "GET", &path, None).map_err(|e| if e.contains("does not have that job") { format!("IonQ gives this account no price for {backend}, so its plan probably does not include it. Check it in IonQ Quantum Cloud, or use the simulator {}.", machine.name.trim_start_matches("qpu.")) } else { e })?;
    let price = price_of(&json!({"value": answer["estimated_total_cost"], "unit": answer["estimated_unit"]})).ok_or("IonQ answered without a price. Try again in a few minutes.")?;
    let seconds = |what: &str| answer[what].as_f64().map(|ms| ms / 1000.0);
    Ok(json!({"value": price.value, "unit": price.unit, "seconds": seconds("estimated_execution_time"), "queue_seconds": seconds("current_predicted_queue_time")}))
}

/// What the user accepted before sending to a quantum computer.
#[derive(Clone, Debug, Default)]
pub struct Paid {
    /// The price on the screen when the user said yes; `None`: nobody said yes.
    pub accepted: Option<Price>,
    /// IonQ's error mitigation.
    pub debias: bool,
}

/// The last check before spending: the price now is not above the accepted one.
fn check_price(machine: &Machine, t: &Translated, shots: u64, paid: &Paid) -> Result<Price, String> {
    if !sends_to_qpus() {
        return Err(format!("This version prepares programs for {} but does not send them. Simulate it here, or send it to the simulator {}.", machine.name, machine.name.trim_start_matches("qpu.")));
    }
    if t.ions.mid_measurements {
        return Err("This program measures and goes on, and there are not enough qubits left to measure at the end instead: IonQ's machines cannot run it. Use fewer qubits, or measure each one once, at the end: `measure q -> c;`.".into());
    }
    if paid.debias && shots < DEBIAS_SHOTS {
        return Err(format!("Debiasing needs {DEBIAS_SHOTS} shots or more. Ask for more shots, or turn it off."));
    }
    let accepted = paid.accepted.as_ref().ok_or("A quantum computer costs money: the price has to be accepted first.")?;
    let now = estimate(machine.name, t.sent.n_qubits as u64, shots, t.ions.one_qubit_gates as u64, t.ions.two_qubit_gates as u64, paid.debias)?;
    let now = price_of(&now).ok_or("IonQ answered without a price. Try again in a few minutes.")?;
    // Half a cent of rounding, no more.
    if now.unit != accepted.unit || now.value > accepted.value + 0.005 {
        return Err(format!("The price changed while you were deciding: it is now {:.2} {}. Nothing was sent. Look at it again.", now.value, now.unit));
    }
    Ok(now)
}

/// Gates shown in the dialog, at most.
const SHOWN: usize = 10_000;

/// The circuit as the dialog shows it, one gate per line.
fn shown(ions: &IonCircuit) -> String {
    if ions.mid_measurements {
        return work::excerpt(&ions.qasm3());
    }
    let input = native_input(ions, SHOWN);
    let gates: Vec<String> = input["circuit"].as_array().into_iter().flatten().map(|g| format!("  {g}")).collect();
    let rest = if ions.gates.len() > SHOWN { format!(",\n  … and {} gates more, not shown here", ions.gates.len() - SHOWN) } else { String::new() };
    format!("{{\"gateset\": \"native\", \"qubits\": {}, \"circuit\": [\n{}{rest}\n]}}", ions.n_qubits, gates.join(",\n"))
}

/// The errors to estimate with; `None` on the simulator without noise.
fn errors_of(machine: &Machine) -> Option<Errors> {
    if machine.name == "ideal" {
        return None;
    }
    // The random pair that the channel leaves is the right one 1 time in 16.
    Some(rates_of(machine).map_or(Errors { two: 0.005, readout: 0.005, typical: true }, |r| Errors { two: r.two * 15.0 / 16.0, readout: r.readout, typical: false }))
}

/// Translates the program without sending it, however long it takes.
pub fn prepare(source: &str, params: &[(String, f64)], backend: &str) -> Result<Value, String> {
    prepare_with_ticket(source, params, backend, true, "", 0)
}

/// Translates the program without sending it: what the IDE shows before
/// confirming. As with IBM, a long one whose answer would be noise is only
/// estimated unless `anyway` (see [`crate::ibm::prepare_with_ticket`]).
pub fn prepare_with_ticket(source: &str, params: &[(String, f64)], backend: &str, anyway: bool, ticket: &str, rounds: usize) -> Result<Value, String> {
    with_ticket(ticket, qr2_lang::watch::STOPPED, rounds, |work| prepare_work(source, params, backend, anyway, work))
}

fn prepare_work(source: &str, params: &[(String, f64)], backend: &str, anyway: bool, work: &Work) -> Result<Value, String> {
    let machine = machine(backend)?;
    let (size, listed) = work::measure(source, params)?;
    if size.qubits > machine.qubits {
        return Err(format!("The program needs {} qubits and {} has {}.{}", size.qubits, machine.name, machine.qubits, smaller(machine)));
    }
    let errors = errors_of(machine);
    let estimate = work::outlook(size.two_qubit_gates(true), size.measurements, errors);
    let too_long = fits(&size, 1).err();
    if too_long.is_some() || (work::hold(&estimate) && !anyway) {
        return Ok(json!({"held": true, "backend": backend, "qubits": size.qubits, "two_qubit_depth": size.depth, "estimate": estimate, "too_long": too_long, "params": listed}));
    }
    let _turn = work.turn(&size)?;
    let t = translate(source, params, machine, work)?;
    let ions = &t.ions;
    let mut out = json!({
        "backend": backend,
        "qubits": t.sent.n_qubits,
        "one_qubit_gates": ions.one_qubit_gates,
        "two_qubit_gates": ions.two_qubit_gates,
        "two_qubit_depth": ions.two_qubit_depth,
        "two_qubit_name": if ions.entangler == Entangler::Zz { "zz" } else { "ms" },
        "mid_measurements": ions.mid_measurements,
        "circuit": shown(ions),
        "rates": rates_of(machine),
        "has_model": rates_of(machine).is_some(),
        "params": listed,
        "estimate": work::outlook(ions.two_qubit_gates as u64, t.sent.ops.iter().filter(|o| matches!(o.kind, OpKind::Measure { .. })).count() as u64, errors),
    });
    for (k, v) in rewrite_json(&t.notes, t.rewrite.as_ref()).as_object().into_iter().flatten() {
        out[k] = v.clone();
    }
    Ok(out)
}

/// Every outcome of a job, for a program's form (see [`crate::ibm::outcomes_json`]).
pub fn outcomes(id: &str) -> Result<Value, String> {
    let job = load_jobs().into_iter().find(|j| j.common.id == id).ok_or("That job is not in the local history.")?;
    Ok(crate::ibm::outcomes_json(&job.common))
}

/// Simulates the native circuit here with those rates.
fn model_counts(t: &Translated, rates: Rates, shots: u64, seconds: f64, stop: &AtomicBool) -> (BTreeMap<String, u64>, Option<Approximate>) {
    let native = t.ions.native_program(&t.sent);
    let sites: Vec<qr2_engine::SiteNoise> = native.ops.iter().map(|op| {
        let mut site = qr2_engine::SiteNoise::default();
        match op.kind {
            // The random qubit is the right one 1 time in 4 (or the pair, 1 in 16).
            OpKind::Gate { .. } => site.depolarize = rates.one * 3.0 / 4.0,
            OpKind::Gate2 { .. } => site.depolarize = rates.two * 15.0 / 16.0,
            OpKind::Measure { .. } => site.flip = [rates.readout; 2],
            _ => {}
        }
        site
    }).collect();
    let n = t.program.n_clbits;
    let (counts, approximate) = work::noisy_counts(native, &sites, shots, seconds, stop);
    let mut out = BTreeMap::new();
    for (bits, count) in counts {
        let bits = t.readout().map_or(bits, |r| r.program_bits(bits));
        *out.entry(bit_string(bits, n)).or_insert(0) += count;
    }
    (out, approximate)
}

// ───────────────────────────── Jobs ─────────────────────────────

/// Stops the local part of the work with that ticket.
pub fn stop(ticket: &str) -> Result<Value, String> {
    work::stop(ticket, "IonQ")
}

/// Sends the program to one of IonQ's simulators or, with `local`, only
/// simulates it here. [`stop`] interrupts it with the same `ticket`.
pub fn submit(source: &str, params: &[(String, f64)], backend: &str, shots: u64, title: &str, local: bool, ticket: &str, rounds: usize) -> Result<Value, String> {
    submit_paid(source, params, backend, shots, title, local, ticket, rounds, &Paid::default(), None)
}

/// The same, with what a quantum computer needs, a price that the user accepted,
/// and with a `sweep`: a `param` and its values, one circuit each in the same job.
#[allow(clippy::too_many_arguments)]
pub fn submit_paid(source: &str, params: &[(String, f64)], backend: &str, shots: u64, title: &str, local: bool, ticket: &str, rounds: usize, paid: &Paid, sweep: Option<(String, Vec<f64>)>) -> Result<Value, String> {
    with_ticket(ticket, STOPPED, rounds, |work| submit_work(source, params, backend, shots, title, local, paid, sweep.as_ref(), work))
}

#[allow(clippy::too_many_arguments)]
fn submit_work(source: &str, params: &[(String, f64)], backend: &str, shots: u64, title: &str, local: bool, paid: &Paid, sweep: Option<&(String, Vec<f64>)>, work: &Work) -> Result<Value, String> {
    let machine = machine(backend)?;
    if machine.kind == Kind::Practice && !local {
        return Err(format!("{backend} is a practice copy: it can only be simulated here. Connect an IonQ account to use IonQ's simulators."));
    }
    let creds = if local { None } else { Some(credentials()?) };
    if !(1..=100_000).contains(&shots) {
        return Err("Shots must be between 1 and 100,000.".into());
    }
    let paying = machine.kind == Kind::Qpu && !local;
    if paying && sweep.is_some() {
        return Err("A sweep goes to IonQ's simulators or runs here. For a quantum computer, turn Sweep off and send one value at a time.".into());
    }
    let runs = sweep_params(source, params, sweep)?;
    let (size, _) = work::measure(source, &runs[0].1)?;
    fits(&size, runs.len())?;
    let rates = rates_of(machine);
    if local && rates.is_none() {
        return Err(if machine.name == "ideal" { "The ideal simulator has no noise to imitate: Run in the IDE already gives that result.".into() } else { format!("IonQ publishes no noise rates for {backend}, and this account cannot read the machine's characterization. Send it to IonQ, or simulate forte-1 here.") });
    }
    let (mut all, mut points, mut approximate) = (Vec::<Translated>::new(), Vec::new(), None);
    for (value, at) in &runs {
        let turn = work.turn(&size)?;
        let t = translate(source, at, machine, work)?;
        drop(turn);
        if let (Some(first), Some((name, _))) = (all.first(), sweep) {
            if first.program.n_clbits != t.program.n_clbits || first.ions.measured != t.ions.measured || first.readout() != t.readout() {
                return Err(format!("At {name} = {value} the program measures or decides differently: sweep a parameter that only changes angles, or send each value on its own."));
            }
        }
        if t.ions.mid_measurements && sweep.is_some() {
            return Err("This program measures and goes on, and there are not enough qubits left to measure at the end instead: IonQ takes it alone, but not in a sweep. Turn Sweep off, or use fewer qubits.".into());
        }
        // Before the simulation, which can be long: there may be nothing to send.
        if paying {
            check_price(machine, &t, shots, paid)?;
        }
        work.watch.begin(Stage::Simulating, 0, 0);
        let (model, how) = rates.map(|r| model_counts(&t, r, shots, work::NOISY_SECONDS / runs.len().min(10) as f64, &work.watch.stop)).unwrap_or_default();
        approximate = less_exact(approximate, how);
        work.check()?;
        let ideal = ideal_counts(source, at, shots, &work.watch.stop);
        work.check()?;
        points.push(SweepPoint { value: *value, two_qubit_gates: t.ions.two_qubit_gates, two_qubit_depth: t.ions.two_qubit_depth, ideal, model, ..Default::default() });
        all.push(t);
    }
    let t = &all[0];
    let (program, ions) = (&t.program, &t.ions);
    // And again right before sending: it is the one that counts.
    let estimated = if paying { Some(check_price(machine, t, shots, paid)?) } else { None };
    work.commit()?;
    let id = match &creds {
        None if points.iter().any(|p| p.model.is_empty()) => return Err("This program is too large to simulate here with noise: its qubits get too entangled, or a single run takes too long. Try with fewer qubits or gates.".into()),
        None => local_id(),
        Some(creds) => {
            let answer = api(creds, "POST", "/jobs", Some(&if sweep.is_some() { sweep_body(machine, &all.iter().map(|t| t.ions.clone()).collect::<Vec<_>>(), shots) } else { job_body(machine, ions, shots, paid.debias) }))?;
            answer["id"].as_str().filter(|id| plain_id(id)).ok_or("IonQ accepted the job but returned no identifier.")?.to_string()
        }
    };
    let single = if sweep.is_none() { points.pop() } else { None }.unwrap_or_default();
    let job = Job {
        common: JobRecord {
            id: id.clone(),
            backend: backend.into(),
            title: title.chars().take(80).collect(),
            created: iso_now(),
            shots,
            n_clbits: program.n_clbits,
            cregs: program.cregs.iter().map(|r| (r.name.clone(), r.start, r.size)).collect(),
            qubits: t.sent.n_qubits,
            two_qubit_gates: ions.two_qubit_gates,
            two_qubit_depth: ions.two_qubit_depth,
            ideal: single.ideal,
            status: if local { "Simulated".into() } else { "Queued".into() },
            model: single.model,
            approximate,
            sweep: sweep.map(|(name, _)| Sweep { name: name.clone(), points }),
            local,
            readout: t.readout().cloned(),
            // The rest is IBM's: placement, calibration, device time, mitigation.
            ..JobRecord::default()
        },
        measured: ions.measured.clone(),
        native: !ions.mid_measurements,
        rates,
        one_qubit_gates: ions.one_qubit_gates,
        seed: None,
        debiased: estimated.is_some() && paid.debias,
        estimated,
        cost: None,
    };
    let _guard = locked(&STORE);
    let mut jobs = load_jobs();
    jobs.insert(0, job.clone());
    trim_jobs(&mut jobs, |j| &j.common);
    if let (Err(e), false) = (save_jobs(&jobs), local) {
        return Err(format!("The job is running at IonQ as {id}, but it could not be added to the list here: {e}. Write that identifier down to look for it in IonQ Quantum Cloud."));
    }
    Ok(job_json(&job))
}

fn job_json(job: &Job) -> Value {
    let mut out = common_json(&job.common);
    out["practice"] = json!(MACHINES.iter().any(|m| m.kind == Kind::Practice && m.name == job.common.backend));
    out["native"] = json!(job.native);
    out["rates"] = json!(job.rates);
    out["one_qubit_gates"] = json!(job.one_qubit_gates);
    out["seed"] = json!(job.seed);
    out["qpu"] = json!(job.common.backend.starts_with("qpu."));
    out["estimated"] = json!(job.estimated);
    out["cost"] = json!(job.cost);
    out["debiased"] = json!(job.debiased);
    out
}

/// Local history, as it was the last time each job was queried.
pub fn jobs() -> Value {
    json!(load_jobs().iter().map(job_json).collect::<Vec<_>>())
}

/// IonQ's probabilities as counts of the program's classical bits.
///
/// Two shapes: `{"3": 0.5}`, an integer whose bit `i` is qubit `i`, and
/// `{"probabilities": {"registers": {name: {"01": 0.5}}}}`, where the first
/// character is bit 0 of the register (`c`, with one bit per measurement) or
/// qubit 0 (`output_all`).
fn read_probabilities(results: &Value, measured: &[(u32, u32)], readout: Option<&Readout>, n_clbits: usize, shots: u64) -> Option<BTreeMap<String, u64>> {
    let registers = &results["probabilities"]["registers"];
    let mut by_bits: BTreeMap<u64, f64> = BTreeMap::new();
    let (table, per_measurement) = match registers.as_object() {
        Some(r) => r.get("c").map(|t| (t, true)).or_else(|| r.get("output_all").map(|t| (t, false)))?,
        None => (results, false),
    };
    for (key, p) in table.as_object().filter(|t| !t.is_empty())? {
        let read: Box<dyn Fn(usize) -> Option<u64>> = if registers.is_object() {
            let bits = key.as_bytes();
            Box::new(move |i| match bits.get(i)? { b'0' => Some(0), b'1' => Some(1), _ => None })
        } else {
            let value: u64 = key.parse().ok()?;
            Box::new(move |i| Some((value >> i) & 1))
        };
        let mut bits = 0;
        for (k, (qubit, clbit)) in measured.iter().enumerate() {
            bits |= read(if per_measurement { k } else { *qubit as usize })? << clbit;
        }
        // In a rewritten circuit those are hidden bits: the program's come from them.
        let bits = readout.map_or(bits, |r| r.program_bits(bits));
        *by_bits.entry(bits).or_insert(0.0) += p.as_f64()?;
    }
    // Whole runs that add up to `shots`: the ones left over by rounding down go
    // to the outcomes that lost the most.
    let total: f64 = by_bits.values().map(|p| p.max(0.0)).sum();
    if total <= 0.0 {
        return None;
    }
    let mut runs: Vec<(u64, u64, f64)> = by_bits.into_iter().map(|(bits, p)| {
        let exact = p.max(0.0) / total * shots as f64;
        (bits, exact as u64, exact.fract())
    }).collect();
    runs.sort_by(|a, b| b.2.total_cmp(&a.2));
    let left = shots.saturating_sub(runs.iter().map(|r| r.1).sum());
    runs.iter_mut().take(left as usize).for_each(|r| r.1 += 1);
    Some(runs.into_iter().filter(|r| r.1 > 0).map(|(bits, n, _)| (bit_string(bits, n_clbits), n)).collect())
}

fn fetch_results(creds: &Credentials, job: &Job, remote: &Value) -> Result<BTreeMap<String, u64>, String> {
    let id = &job.common.id;
    let artifact = remote["results"][PROBABILITIES]["id"].as_str().filter(|a| plain_id(a));
    let results = if job.native {
        api(creds, "GET", &format!("/jobs/{id}/results/probabilities"), None)?
    } else {
        api(creds, "GET", &format!("/jobs/{id}/artifacts/{}", artifact.ok_or("IonQ finished the job but lists no probabilities for it.")?), None)?
    };
    counts_of(job, &results)
}

fn counts_of(job: &Job, results: &Value) -> Result<BTreeMap<String, u64>, String> {
    read_probabilities(results, &job.measured, job.common.readout.as_ref(), job.common.n_clbits, job.common.shots).ok_or_else(|| "IonQ returned results in a format this version does not understand.".into())
}

/// The results of a sweep, in the order of its values. Each circuit became a
/// job of its own at IonQ, which carries the name it was sent with. IonQ does
/// not say in which order it lists them: without the names, nothing is shown.
fn fetch_sweep(creds: &Credentials, job: &Job, remote: &Value, values: usize) -> Result<Vec<BTreeMap<String, u64>>, String> {
    let children: Vec<&str> = remote["child_job_ids"].as_array().into_iter().flatten().filter_map(|id| id.as_str().filter(|id| plain_id(id))).collect();
    let mut found: Vec<Option<BTreeMap<String, u64>>> = vec![None; values];
    if children.len() == values {
        for id in children {
            let name = api(creds, "GET", &format!("/jobs/{id}"), None)?["name"].as_str().and_then(|n| n.parse::<usize>().ok());
            if let Some(place) = name.and_then(|k| found.get_mut(k)) {
                *place = Some(counts_of(job, &api(creds, "GET", &format!("/jobs/{id}/results/probabilities"), None)?)?);
            }
        }
    }
    found.into_iter().collect::<Option<_>>().ok_or_else(|| "IonQ finished the sweep but does not say which result belongs to which value, so they are not shown. They are in IonQ Quantum Cloud. Send the values one by one instead.".into())
}

/// Asks IonQ about a job and, if it has finished, brings its results.
pub fn refresh(id: &str) -> Result<Value, String> {
    let known = load_jobs().into_iter().find(|j| j.common.id == id).ok_or("That job is not in the local history.")?;
    let here = known.common.counts.is_some() || known.common.sweep.as_ref().is_some_and(|s| s.points.iter().all(|p| p.counts.is_some()));
    if known.common.local || (is_final(&known.common.status) && (here || known.common.status != "Completed")) {
        return Ok(job_json(&known));
    }
    let creds = credentials()?;
    let remote = api(&creds, "GET", &format!("/jobs/{id}"), None)?;
    let status = match remote["status"].as_str().unwrap_or("") {
        "completed" => "Completed",
        "failed" => "Failed",
        "canceled" => "Cancelled",
        "started" => "Running",
        _ => "Queued",
    };
    let sweep = known.common.sweep.as_ref().filter(|_| status == "Completed").map(|s| fetch_sweep(&creds, &known, &remote, s.points.len()));
    let counts = if status == "Completed" && sweep.is_none() { Some(fetch_results(&creds, &known, &remote)?) } else { None };
    // Only informative: without it the results are shown anyway.
    let cost = if status == "Completed" && known.estimated.is_some() { api(&creds, "GET", &format!("/jobs/{id}/cost"), None).ok().and_then(|c| price_of(&c["cost"])) } else { None };
    update_job(id, |job| {
        job.cost = cost;
        job.common.status = still_cancelling(&job.common.status, status);
        job.common.error = (status == "Failed").then(|| explain_failure(&remote["failure"]));
        job.common.counts = counts;
        match sweep {
            Some(Ok(all)) => job.common.sweep.iter_mut().flat_map(|s| &mut s.points).zip(all).for_each(|(p, c)| p.counts = Some(c)),
            Some(Err(e)) => job.common.error = Some(e),
            None => {}
        }
        job.seed = remote["noise"]["seed"].as_i64();
    })
}

pub fn cancel(id: &str) -> Result<Value, String> {
    if id.starts_with("local-") {
        return Err("A local simulation has nothing to cancel.".into());
    }
    if !load_jobs().iter().any(|j| j.common.id == id) {
        return Err("That job is not in the local history.".into());
    }
    api(&credentials()?, "PUT", &format!("/jobs/{id}/status/cancel"), None)?;
    update_job(id, |job| crate::ibm::mark_cancelling(&mut job.common.status))
}

/// Removes a job from the local history (does not delete it from IonQ).
pub fn forget(id: &str) -> Value {
    let _guard = locked(&STORE);
    let mut jobs = load_jobs();
    jobs.retain(|j| j.common.id != id);
    let _ = save_jobs(&jobs);
    json!(jobs.iter().map(job_json).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BELL: &str = "qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;";

    /// A job goes to a simulator, and to a machine only when that is turned on.
    #[test]
    fn no_job_can_reach_a_quantum_computer() {
        for m in MACHINES.iter() {
            let ions = translate(BELL, &[], m, &Work::default()).unwrap().ions;
            let body = job_body(m, &ions, 100, true);
            if m.kind == Kind::Qpu {
                assert!(body["backend"] == m.name && body["noise"].is_null() && body["settings"]["error_mitigation"]["debiasing"] == true, "{body}");
                continue;
            }
            assert!(body["settings"].is_null());
            assert_eq!((body["backend"].as_str(), body["noise"]["model"].as_str()), (Some("simulator"), Some(m.name)));
        }
        // Neither with a price accepted: it is turned off, before an account is even looked for.
        let paid = Paid { accepted: Some(Price { value: 1e9, unit: "usd".into() }), debias: false };
        for m in MACHINES.iter().filter(|m| m.kind == Kind::Qpu) {
            let t = translate(BELL, &[], m, &Work::default()).unwrap();
            assert!(check_price(m, &t, 100, &paid).unwrap_err().contains("does not send them"));
        }
        assert!(prepare(BELL, &[], "qpu.aria-1").unwrap_err().contains("does not know"));
        assert!(submit(BELL, &[], "fake_forte", 100, "t", false, "fake-test", 0).unwrap_err().contains("practice copy"));
    }

    #[test]
    fn each_kind_of_circuit_travels_in_its_format() {
        let forte = translate(BELL, &[], machine("forte-1").unwrap(), &Work::default()).unwrap().ions;
        let body = job_body(machine("forte-1").unwrap(), &forte, 500, false);
        assert_eq!((body["type"].as_str(), body["shots"].as_u64()), (Some("ionq.circuit.v1"), Some(500)));
        assert_eq!((body["input"]["gateset"].as_str(), body["input"]["qubits"].as_u64()), (Some("native"), Some(2)));
        assert!(body["input"]["circuit"].as_array().unwrap().contains(&json!({"gate": "zz", "targets": [0, 1], "angle": 0.25})), "{body}");
        assert!(serde_json::from_str::<Value>(&shown(&forte)).is_ok_and(|v| v == body["input"]));
        let aria = native_input(&translate(BELL, &[], machine("aria-1").unwrap(), &Work::default()).unwrap().ions, usize::MAX);
        assert!(aria["circuit"].as_array().unwrap().iter().any(|g| g["gate"] == "ms" && g["phases"].as_array().is_some_and(|p| p.len() == 2)), "{aria}");
        let middle = "qreg q[25]; creg c[2]; h q[0]; measure q[0] -> c[0]; h q[0]; measure q[0] -> c[1];"; // no room to measure at the end
        let aria = machine("aria-1").unwrap();
        let body = job_body(aria, &translate(middle, &[], aria, &Work::default()).unwrap().ions, 10, false);
        assert_eq!(body["type"], "ionq.qasm3.v1");
        assert!(body["input"]["data"].as_str().unwrap().starts_with("OPENQASM 3.0;"));
    }

    /// Both result formats, as the documentation gives them.
    #[test]
    fn results_are_read_with_the_right_bit_order() {
        let straight = [(0, 0), (1, 1), (2, 2)];
        // Integer keys: qubit i is worth 2^i.
        let counts = read_probabilities(&json!({"0": 0.4619140625, "1": 0.017578125, "7": 0.5205078125}), &straight, None, 3, 1024).unwrap();
        assert_eq!(counts, [("000".into(), 473), ("001".into(), 18), ("111".into(), 533)].into());
        // Only qubit 2 is measured, into bit 0: the rest is added up.
        // The runs add up to what was asked for.
        let thirds = read_probabilities(&json!({"0": 0.3333, "1": 0.3333, "7": 0.3334}), &straight, None, 3, 100).unwrap();
        assert_eq!(thirds.values().sum::<u64>(), 100, "{thirds:?}");
        assert_eq!(read_probabilities(&json!({"4": 0.25, "5": 0.25, "1": 0.5}), &[(2, 0)], None, 1, 100).unwrap(), [("0".into(), 50), ("1".into(), 50)].into());
        // Registers: bit 0 on the left. `c` has one bit per measurement.
        let registers = json!({"probabilities": {"registers": {"c": {"110": 0.52, "111": 0.48}, "output_all": {"10": 0.52, "00": 0.48}}}});
        assert_eq!(read_probabilities(&registers, &[(0, 2), (0, 0), (1, 1)], None, 3, 100).unwrap(), [("101".into(), 52), ("111".into(), 48)].into());
        // As IonQ answered on 2026-12-22 (`ideal`): c[2] is measured first and is always 1.
        let real = json!({"probabilities": {"registers": {"output_all": {"11": 0.50390625, "00": 0.49609375}, "c": {"100": 0.49609375, "111": 0.50390625}}}});
        assert_eq!(read_probabilities(&real, &[(0, 2), (0, 0), (1, 1)], None, 3, 1024).unwrap(), [("100".into(), 508), ("111".into(), 516)].into());
        let all = json!({"probabilities": {"registers": {"output_all": {"100": 1.0}}}});
        assert_eq!(read_probabilities(&all, &straight, None, 3, 10).unwrap(), [("001".into(), 10)].into());
        for bad in [json!({}), json!(null), json!({"x": 1.0}), json!({"probabilities": {"registers": {"output_all": {"2": 1.0}}}})] {
            assert_eq!(read_probabilities(&bad, &straight, None, 3, 10), None, "{bad}");
        }
    }

    /// The local model against the formula: a Bell pair keeps its parity unless
    /// one of the errors that break it happens.
    #[test]
    fn the_local_model_follows_the_published_rates() {
        let t = translate(BELL, &[], machine("fake_forte").unwrap(), &Work::default()).unwrap();
        let rates = Rates { one: 0.0, two: 0.2, readout: 0.0 };
        let shots = 40_000;
        let counts = model_counts(&t, rates, shots, work::NOISY_SECONDS, &AtomicBool::new(false)).0;
        let odd = (counts.get("01").unwrap_or(&0) + counts.get("10").unwrap_or(&0)) as f64 / shots as f64;
        // The pair becomes a random one: wrong parity half of the time.
        assert!((odd - 0.1).abs() < 0.01, "{odd}");
        let clean = model_counts(&t, Rates { one: 0.0, two: 0.0, readout: 0.0 }, 500, work::NOISY_SECONDS, &AtomicBool::new(false)).0;
        assert!(clean.keys().all(|k| k == "00" || k == "11"), "{clean:?}");
        assert!(prepare(BELL, &[], "fake_aria").unwrap()["circuit"].as_str().unwrap().contains("\"ms\""));
    }

    #[test]
    fn what_ionq_refuses_is_said_before_sending() {
        let decides = "qreg q[2]; creg c[2]; h q[0]; measure q[0] -> c[0]; if (c[0] == 1) x q[1]; measure q[1] -> c[1];";
        // Deciding on measured bits is rewritten as controlled gates, and said.
        let rewritten = prepare(decides, &[], "fake_forte").unwrap();
        assert!(rewritten["rewrites"][0].as_str().unwrap().contains("deferred measurement"), "{rewritten}");
        // A loop that can go on as long as the coin says is cut, and it is said.
        let endless = "qreg q[1]; creg c[1]; measure q[0] -> c[0]; while (c[0] == 0) { h q[0]; measure q[0] -> c[0]; }";
        let cut = prepare_with_ticket(endless, &[], "fake_forte", true, "", 5).unwrap();
        assert!(cut["rewrites"][0].as_str().unwrap().contains("written out 5 times") && cut["cut_rounds"] == 5, "{cut}");
        assert_eq!(prepare(endless, &[], "fake_forte").unwrap()["cut_rounds"], qr2_lang::device::ROUNDS);
        assert!(prepare("qreg q[26]; creg c[26]; h q; measure q -> c;", &[], "fake_aria").unwrap_err().contains("has 25"));
        assert!(explain_failure(&json!({"code": "SimulationTimeout", "message": "x"})).contains("fewer qubits"));
        // As IonQ answered: it does not say whose fault it is, and neither do we.
        assert!(explain_failure(&json!({"code": "SimulationError", "message": "could not execute simulation"})).contains("gives no reason"));
        assert_eq!(explain_failure(&json!({"code": "PreflightError", "message": "Unknown gate: ccx"})), "IonQ reported: Unknown gate: ccx (PreflightError)");
        assert!(explain_http(401, "{\"statusCode\":401}").contains("API key"));
    }

    /// The fidelity of a depolarizing channel, there and back.
    #[test]
    fn rates_come_from_the_characterization() {
        let rates = rates_from(&json!({"fidelity": {"1q": {"median": 0.9998}, "2q": {"median": 0.994}, "spam": {"median": 0.9962}}})).unwrap();
        assert!((rates.one - 0.0004).abs() < 1e-12 && (rates.two - 0.008).abs() < 1e-12 && (rates.readout - 0.0038).abs() < 1e-12);
        // The documentation only promises `spam`.
        assert_eq!(rates_from(&json!({"fidelity": {"spam": {"median": 0.9962}}})), None);
    }
}
