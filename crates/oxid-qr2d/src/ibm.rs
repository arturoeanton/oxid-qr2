//! Bridge to **IBM Quantum Platform**: send a program to a real quantum
//! computer and bring back the results.
//!
//! ## Where the credential lives
//! The API key is stored in `~/.config/oxid-qr2/ibm.json` with permissions
//! `600`, outside any repository. The browser sends it ONCE, when
//! connecting; after that it only travels from this process to IBM. No
//! response of this module returns it: the IDE only sees its last four characters.
//!
//! ## What is sent to IBM
//! The circuit translated to the native gates of the device
//! ([`qr2_lang::isa`]) as OpenQASM 3, the number of shots and nothing else:
//! no source code, no comments, no file names.
//!
//! ## API
//! Qiskit Runtime REST: `POST /v1/jobs` with the `sampler` primitive
//! (version 2), or `estimator` for expectation values (see [`crate::estimator`]):
//! the circuit without its final measurements, a barrier on the device's
//! last qubit so that it is as wide as the device, and each observable as
//! `{label: coefficient}` with labels of that width (qubit 0 on the right). Authentication is an IBM Cloud IAM token, which lasts one
//! hour and is renewed automatically.
//!
//! ## What a job may cost
//! Every job carries a time limit (`cost`, in seconds of the device, which
//! is what Qiskit sends for `max_execution_time`): IBM cancels a job that
//! goes past it, so a mistake cannot use up the instance's time.
//!
//! ## Error mitigation
//! Two Sampler options, chosen in the dialog: Pauli twirling (of the gates
//! and of the readouts) and dynamical decoupling. What a circuit cannot take
//! is left out and said: readout twirling with measurements in the middle,
//! and both for circuits that decide while they run. Expectation values can
//! also ask for readout correction (TREX) and zero-noise extrapolation (ZNE).
//!
//! ## Dynamic circuits
//! A program with `if` on measured bits goes as OpenQASM 3 `if` / `else`
//! blocks (see [`qr2_lang::isa`]), to devices whose configuration lists
//! `if_else` or the `dynamic_circuits` feature. Their `conditional` field is
//! not used: on Heron devices it says `false` while they run them.
//!
//! ## Fractional gates
//! Heron devices also run `rzz(θ)` (`0 < θ ≤ π/2`) and `rx(θ)` when their
//! configuration lists them. Chosen in the dialog (on by default), the
//! translation uses them where they save gates (see [`qr2_lang::isa`]). IBM
//! does not combine them with dynamic circuits; the circuit carries the
//! definition of `rzz` that Qiskit writes, since IBM reads it with Qiskit and
//! `rzz` is not in `stdgates.inc`. A circuit with any fractional gate cannot
//! be twirled, and zero-noise extrapolation repeats `cz`: in those cases the
//! circuit keeps `cz`, or the gates are not twirled, and the job says so. The
//! local model uses each coupling's calibrated `rzz` error. IBM twirls no
//! gate of a circuit with any fractional gate, so they are used only where
//! they save two-qubit gates or layers.
//!
//! ## Jobs made elsewhere
//! [`remote_jobs`] lists the instance's jobs and [`import`] brings one into the
//! local list: OpenQASM circuits are simulated here for the ideal result
//! (their `$n` qubits renumbered from 0); QPY, which Qiskit sends, is not read.
//!
//! ## Sweeps
//! A `param` run at several values travels as one job with one pub per value
//! (up to [`MAX_SWEEP`]): the queue is waited for once, which is what a batch
//! would give, and the free plan allows it (it has no sessions). The results
//! come back one per pub, in order.
//!
//! ## Practice devices
//! `fake_kingston` and its siblings are copies of real devices: their
//! connections and one day's calibration, kept in `practice/*.json` (written
//! with `oxid-qr2d ibm-snapshot <device>`). They need no account and use no
//! compute time: a program is translated for them and simulated here with
//! their noise, exactly as "Simulate here first" does for the real device.

use qr2_lang::device::{decides, defer, measure_everything, unroll_up_to, ForDevice, Readout};
use crate::work::{self, fits, with_ticket, Approximate, Errors, Work};
use qr2_lang::isa::{to_isa_watched, Calibration, IsaCircuit, Target};
use qr2_lang::watch::{Stage, Watch};
use qr2_lang::{compile_with, CompileEnv, CompileOptions, Fusion, Program};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const IAM_URL: &str = "https://iam.cloud.ibm.com/identity/token";
const API_VERSION: &str = "2026-04-15";
/// Name this client identifies itself with to the API.
const USER_AGENT: &str = "quantum-rest-client/0.1";
/// How many jobs the local history remembers.
pub(crate) const MAX_JOBS: usize = 50;
/// Longest time limit IBM accepts for one job, in seconds (three hours).
pub const MAX_SECONDS: u64 = 10_800;
/// Pulses that fill the idle time of each qubit (dynamical decoupling).
const DD_SEQUENCE: &str = "XpXm";

/// What the dialog asked for to reduce the device's errors.
#[derive(Clone, Copy, Default, Debug)]
pub struct Mitigation {
    pub twirling: bool,
    pub dd: bool,
    /// Expectation values only: readout correction (TREX) and zero-noise extrapolation.
    pub trex: bool,
    pub zne: bool,
    /// Use the fractional gates `rzz(θ)` and `rx(θ)` where the device offers them.
    pub fractional: bool,
}

/// What an Estimator job remembers: the observables and their values.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct EstimatorJob {
    /// As written, one per observable.
    pub observables: Vec<String>,
    /// Exact values (from the state vector; empty above 20 qubits).
    pub exact: Vec<f64>,
    /// The device's noise model, uncorrected and with the corrections asked for.
    pub model: Vec<f64>,
    pub model_corrected: Vec<f64>,
    /// The corrections that `model_corrected` applies, in words.
    pub corrections: Vec<String>,
    /// From the device, once it has finished: values and their standard errors.
    pub device: Option<Vec<f64>>,
    pub device_std: Option<Vec<f64>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub api_key: String,
    pub crn: String,
    /// `us` or `eu-de`.
    #[serde(default)]
    pub region: String,
}

/// What is remembered about each submitted job: what is needed to read its
/// results (which bit belongs to which register) and to compare them with the ideal.
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct JobRecord {
    pub id: String,
    pub backend: String,
    pub title: String,
    pub created: String,
    pub shots: u64,
    pub n_clbits: usize,
    /// `(name, first bit, size)` of each classical register.
    pub cregs: Vec<(String, u32, u32)>,
    pub qubits: usize,
    pub physical: Vec<u32>,
    pub two_qubit_gates: usize,
    pub two_qubit_depth: usize,
    /// How many of the two-qubit gates are fractional `rzz`.
    #[serde(default)]
    pub fractional_gates: usize,
    pub swaps: usize,
    /// Result of the ideal simulator with the same number of shots (bits → count).
    #[serde(default)]
    pub ideal: BTreeMap<String, u64>,
    #[serde(default)]
    pub status: String,
    /// The same native circuit simulated here with the device's published
    /// error rates (bits → count).
    #[serde(default)]
    pub model: BTreeMap<String, u64>,
    /// Rates used by that model: (two-qubit, readout).
    #[serde(default)]
    pub model_rates: Option<(f64, f64)>,
    /// The job ran only on this computer (it was not sent to IBM).
    #[serde(default)]
    pub local: bool,
    /// The model used the calibration of each qubit (not the chip medians).
    #[serde(default)]
    pub model_calibrated: bool,
    /// The model was a large one: how it was simulated.
    #[serde(default)]
    pub approximate: Option<Approximate>,
    /// Result from the device, once it has finished (bits → count).
    #[serde(default)]
    pub counts: Option<BTreeMap<String, u64>>,
    #[serde(default)]
    pub error: Option<String>,
    /// Time limit the job was sent with, in seconds (0: jobs from before there was one).
    #[serde(default)]
    pub max_seconds: u64,
    /// Device time that IBM billed for the job, once it is known.
    #[serde(default)]
    pub used_seconds: Option<f64>,
    /// IBM's estimate of the device time, given while the job waits.
    #[serde(default)]
    pub estimated_seconds: Option<f64>,
    /// Error mitigation the job was sent with, in words.
    #[serde(default)]
    pub mitigation: Vec<String>,
    /// An Estimator job (expectation values) instead of a Sampler one.
    #[serde(default)]
    pub estimator: Option<EstimatorJob>,
    /// A parameter run at several values in this same job.
    #[serde(default)]
    pub sweep: Option<Sweep>,
    /// Made outside oxid-qr2 (Qiskit, another program) and brought into the list.
    #[serde(default)]
    pub imported: bool,
    /// The circuit was rewritten for the device: how to rebuild the program's
    /// bits from the ones it returns (`None`: they are the program's own).
    #[serde(default)]
    pub readout: Option<Readout>,
}

pub(crate) fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("OXID_QR2_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    // Never the current folder: it may be a repository, and there are keys in here.
    let base = base.unwrap_or_else(|| std::env::home_dir().filter(|p| p.is_absolute()).unwrap_or_else(std::env::temp_dir).join(".config"));
    base.join("oxid-qr2")
}

/// Holds a file of the settings folder while it is read, changed and written:
/// against the other threads of this server and against another server.
pub(crate) fn locked(own: &'static Mutex<()>) -> (std::sync::MutexGuard<'static, ()>, Option<std::fs::File>) {
    let guard = own.lock().unwrap_or_else(|e| e.into_inner());
    let dir = config_dir();
    let file = std::fs::create_dir_all(&dir).ok().and_then(|()| std::fs::File::create(dir.join("settings.lock")).ok());
    // A disk without locks is not a reason to stop: the mutex is still held.
    (guard, file.filter(|f| f.lock().is_ok()))
}

/// Writes a file that only its owner can read. The new content replaces the old
/// one in a single step: a power cut never leaves half a file.
pub(crate) fn write_private(name: &str, content: &str) -> Result<(), String> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let (path, new) = (dir.join(name), dir.join(format!("{name}.{}.new", std::process::id())));
    let _ = std::fs::remove_file(&new);
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&new).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        file.write_all(content.as_bytes()).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    std::fs::write(&new, content).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    std::fs::rename(&new, &path).map_err(|e| format!("Could not write {}: {e}", path.display()))
}

pub fn load_credentials() -> Option<Credentials> {
    let text = std::fs::read_to_string(config_dir().join("ibm.json")).ok()?;
    let creds: Credentials = serde_json::from_str(&text).ok()?;
    (!creds.api_key.is_empty() && !creds.crn.is_empty()).then_some(creds)
}

static STORE: Mutex<()> = Mutex::new(());

fn load_jobs() -> Vec<JobRecord> {
    // One by one: a job this version cannot read does not take the others with it.
    let list: Vec<Value> = read_private("ibm_jobs.json");
    list.into_iter().filter_map(|job| serde_json::from_value(job).ok()).collect()
}

/// Reads one of the files of [`write_private`]. If it exists but cannot be read
/// it is set aside as `<name>.damaged`: the next save must not erase it.
pub(crate) fn read_private<T: serde::de::DeserializeOwned + Default>(name: &str) -> T {
    let path = config_dir().join(name);
    let Ok(bytes) = std::fs::read(&path) else { return T::default() };
    serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        let _ = std::fs::rename(&path, config_dir().join(format!("{name}.damaged")));
        T::default()
    })
}

fn save_jobs(jobs: &[JobRecord]) -> Result<(), String> {
    write_private("ibm_jobs.json", &serde_json::to_string(jobs).map_err(|e| e.to_string())?)
}

fn update_job(id: &str, change: impl FnOnce(&mut JobRecord)) -> Option<JobRecord> {
    let _guard = locked(&STORE);
    let mut jobs = load_jobs();
    let job = jobs.iter_mut().find(|j| j.id == id)?;
    change(job);
    let out = job.clone();
    let _ = save_jobs(&jobs);
    Some(out)
}

// ─────────────────────────────── HTTP ───────────────────────────────

pub(crate) fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(40)).user_agent(USER_AGENT).build()
}

/// Current IAM token: `(key fingerprint, token, expiry)`.
static TOKEN: Mutex<Option<(u64, String, Instant)>> = Mutex::new(None);

fn fingerprint(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// Readable message from an IBM error response: `{"errors": [{"message": …}]}`.
/// Explains an IBM error in plain words: what happened and what to do.
/// `code` is the number from the IBM Quantum error registry (if there was one),
/// `http` the HTTP status (0 if not applicable) and `message` the original text.
/// Anything not recognized is shown as is, with its code.
pub fn explain(code: Option<i64>, http: u16, message: &str) -> String {
    let known = match code {
        Some(1200 | 1201 | 1219) => Some("IBM did not accept the API key: it may be mistyped, expired or revoked. Create a new key in IBM Quantum Platform, then Disconnect and connect again."),
        Some(1202) => Some("Too many requests in a short time (IBM allows about five job submissions per minute). Wait a minute and try again."),
        Some(1209 | 1214) => Some("This account is not allowed to run this kind of job. Ask the owner of the IBM Cloud account to give your user access to the Quantum instance."),
        Some(1215 | 1249) => Some("This device is not part of your plan, or it no longer exists. Pick another device from the list."),
        Some(1218 | 1250 | 1377) => Some("Your instance has used all the device time of its plan. It renews at the start of the next period; until then, use Simulate here first. A paid plan or the account administrator can raise the limit."),
        Some(1232) => Some("This device is not accepting more jobs from your instance right now. Wait for your pending jobs to finish, or cancel them."),
        Some(1233 | 1369) => Some("The device is reserved by another user for now. Pick another device or try again later."),
        Some(1291) => Some("IBM no longer has this job (it may have been deleted, or it belongs to another instance). Remove it from the list."),
        Some(1299 | 1306) => Some("The job already finished, so there is nothing to cancel."),
        Some(1302 | 1317) => Some("IBM cancelled the job because it waited too long before running. Send it again, preferably to a device with a shorter queue."),
        Some(1304 | 1320) => Some("The job ran longer than the time IBM allows and was stopped. Use fewer shots or a smaller circuit."),
        Some(1336 | 1520) => Some("The circuit is too large for the device's limits. Use fewer shots, fewer qubits or a shorter program."),
        Some(1370 | 1371) => Some("The plan of this instance is not active. Check the instance in IBM Quantum Platform, or connect a different one."),
        Some(1506 | 1502 | 1515 | 1518 | 1600) => Some("IBM could not read the circuit this version sent. This is a problem in oxid-qr2, not in your program: please report it with the program that caused it."),
        Some(1517) => Some("The device rejected a gate that is not native to it. This is a problem in oxid-qr2's translator, not in your program: please report it with the program that caused it."),
        Some(1522 | 1524 | 1553) => Some("The device does not support the run-time decisions this circuit uses."),
        _ => None,
    };
    if let Some(text) = known {
        return text.to_string();
    }
    let detail = message.trim();
    let tag = code.map(|c| format!(" (IBM code {c})")).unwrap_or_default();
    match http {
        401 => "IBM rejected the credentials. The API key may have been revoked: Disconnect and connect again with a new key.".into(),
        429 => "Too many requests in a short time. Wait a minute and try again.".into(),
        500..=599 => format!("IBM Quantum is having trouble right now{tag}. Nothing was lost: try again in a few minutes."),
        _ if detail.is_empty() => format!("IBM answered with an error{tag} and no explanation."),
        // The original message may contain several sentences and links: the first one is enough.
        _ => format!("IBM reported: {}{tag}", detail.split(" -- ").next().unwrap_or(detail)),
    }
}

fn error_text(code: u16, body: &str) -> String {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let first = parsed.as_ref().map(|v| &v["errors"][0]);
    let number = first.and_then(|e| e["code"].as_i64().or_else(|| e["code"].as_str().and_then(|s| s.parse().ok())));
    let detail = parsed.as_ref().and_then(|v| v["errors"][0]["message"].as_str().or(v["errorMessage"].as_str()).or(v["detail"].as_str()).or(v["message"].as_str())).unwrap_or("");
    if code == 400 && (detail.contains("apikey") || detail.contains("API key")) {
        return "IBM did not accept the API key. Check that you copied all 44 characters.".into();
    }
    if detail == "device not found" {
        return "That device does not exist in this instance. Pick one from the list.".into();
    }
    explain(number, code, detail)
}

fn token(creds: &Credentials) -> Result<String, String> {
    let print = fingerprint(&creds.api_key);
    {
        let cache = TOKEN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((p, t, until)) = cache.as_ref() {
            if *p == print && Instant::now() < *until {
                return Ok(t.clone());
            }
        }
    }
    let response = agent().post(IAM_URL).set("Accept", "application/json").send_form(&[("grant_type", "urn:ibm:params:oauth:grant-type:apikey"), ("apikey", &creds.api_key)]);
    let body: Value = match response {
        Ok(r) => r.into_json().map_err(|e| format!("Unreadable answer from IBM Cloud: {e}"))?,
        Err(ureq::Error::Status(code, r)) => return Err(error_text(code, &r.into_string().unwrap_or_default())),
        Err(e) => return Err(format!("Could not reach IBM Cloud: {e}")),
    };
    let access = body["access_token"].as_str().ok_or("IBM Cloud did not return a token.")?.to_string();
    let lifetime = body["expires_in"].as_u64().unwrap_or(3600).saturating_sub(120).max(60);
    *TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = Some((print, access.clone(), Instant::now() + Duration::from_secs(lifetime)));
    Ok(access)
}

fn base_url(creds: &Credentials) -> &'static str {
    if creds.region == "eu-de" { "https://eu-de.quantum.cloud.ibm.com/api" } else { "https://quantum.cloud.ibm.com/api" }
}

/// One call to the Qiskit Runtime API. Returns `Null` if there is no body.
fn api(creds: &Credentials, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let bearer = format!("Bearer {}", token(creds)?);
    let request = agent()
        .request(method, &format!("{}{path}", base_url(creds)))
        .set("Authorization", &bearer)
        .set("Service-CRN", &creds.crn)
        .set("IBM-API-Version", API_VERSION)
        .set("Accept", "application/json");
    let response = match body {
        Some(b) => request.send_json(b.clone()),
        None => request.call(),
    };
    match response {
        Ok(r) => {
            let text = r.into_string().map_err(|e| format!("Unreadable answer from IBM: {e}"))?;
            if text.trim().is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|e| format!("Unreadable answer from IBM: {e}")) }
        }
        Err(ureq::Error::Status(code, r)) => Err(error_text(code, &r.into_string().unwrap_or_default())),
        Err(e) => Err(format!("Could not reach IBM Quantum: {e}")),
    }
}

// ─────────────────────────── Status and connection ───────────────────────────

pub(crate) fn tail(text: &str, n: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(n)..].iter().collect()
}

/// What the IDE may know about the credential: that it exists and how it ends.
fn describe(creds: &Credentials) -> Value {
    // The CRN ends in `…:<instance id>::`.
    let instance = creds.crn.trim_end_matches(':').rsplit(':').next().unwrap_or("").to_string();
    json!({
        "connected": true,
        "key_hint": tail(&creds.api_key, 4),
        "instance": tail(&instance, 8),
        "region": if creds.region == "eu-de" { "eu-de" } else { "us" },
        "stored_in": config_dir().join("ibm.json").display().to_string(),
    })
}

pub fn status() -> Value {
    match load_credentials() {
        Some(creds) => describe(&creds),
        None => json!({"connected": false, "stored_in": config_dir().join("ibm.json").display().to_string()}),
    }
}

/// Tests the credential against IBM and saves it only if it works.
pub fn connect(api_key: &str, crn: &str, region: &str) -> Result<Value, String> {
    let creds = Credentials { api_key: api_key.trim().to_string(), crn: crn.trim().to_string(), region: if region == "eu-de" { "eu-de".into() } else { "us".into() } };
    if creds.api_key.len() < 20 || creds.api_key.contains(char::is_whitespace) {
        return Err("That does not look like an IBM Cloud API key (it has 44 characters and no spaces).".into());
    }
    if !creds.crn.starts_with("crn:") {
        return Err("The instance CRN starts with `crn:`. Copy it from the Instances page of IBM Quantum Platform.".into());
    }
    api(&creds, "GET", "/v1/backends", None)?;
    write_private("ibm.json", &serde_json::to_string_pretty(&creds).map_err(|e| e.to_string())?)?;
    Ok(describe(&creds))
}

/// Forgets the credential (the job history stays).
pub fn disconnect() -> Value {
    let _ = std::fs::remove_file(config_dir().join("ibm.json"));
    *TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    status()
}

fn credentials() -> Result<Credentials, String> {
    load_credentials().ok_or_else(|| "Not connected to IBM Quantum.".to_string())
}

/// Devices of the instance and how much compute time is left.
pub fn devices() -> Result<Value, String> {
    let practice = PRACTICE.iter().map(Practice::listing);
    // Without an account there is still something to work with.
    let Ok(creds) = credentials() else { return Ok(json!({"devices": practice.collect::<Vec<_>>(), "usage": null})) };
    let list = api(&creds, "GET", "/v1/backends", None)?;
    let mut devices: Vec<Value> = list["devices"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|d| {
                    let metric = |name: &str| d["performance_metrics"][name]["value"].as_f64();
                    json!({
                        "name": d["name"],
                        "qubits": d["qubits"],
                        "online": d["status"]["name"] == "online",
                        "status": d["status"]["name"],
                        "reason": d["status"]["reason"],
                        "queue": d["queue_length"],
                        "processor": format!("{} r{}", d["processor_type"]["family"].as_str().unwrap_or("?"), d["processor_type"]["revision"].as_str().unwrap_or("?")),
                        "two_qubit_error": metric("two_q_error_median"),
                        "readout_error": metric("readout_error_median"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    devices.extend(practice);
    // Usage is informative: if it fails, the devices are shown anyway.
    let usage = api(&creds, "GET", "/v1/instances/usage", None).ok().map(|u| {
        json!({
            "used_seconds": u["usage_consumed_seconds"],
            "limit_seconds": u["usage_limit_seconds"],
            "limit_reached": u["usage_limit_reached"],
            "period_end": u["usage_period"]["end_time"],
        })
    });
    Ok(json!({"devices": devices, "usage": usage}))
}

// ───────────────────────── Prepare and submit ─────────────────────────

/// What a device can do that does not change between calibrations.
#[derive(Clone)]
struct Device {
    target: Arc<Target>,
    /// It runs `if` blocks on measured bits (dynamic circuits).
    dynamic: bool,
    /// It offers the fractional gates `rzz(θ)` and `rx(θ)`.
    fractional: bool,
}

impl Device {
    /// The same device, translating with its fractional gates when `wanted`.
    fn with_fractional(&self, wanted: bool) -> Device {
        let mut target = (*self.target).clone();
        target.fractional = wanted && self.fractional;
        Device { target: Arc::new(target), ..self.clone() }
    }
}

/// Devices already queried.
static TARGETS: Mutex<Option<HashMap<String, Device>>> = Mutex::new(None);

/// Does this configuration say that the device runs dynamic circuits?
fn runs_decisions(config: &Value) -> bool {
    let lists = |key: &str, item: &str| config[key].as_array().is_some_and(|a| a.iter().any(|v| v == item));
    lists("supported_instructions", "if_else") || lists("supported_features", "dynamic_circuits")
}

/// Translates for `device`, and refuses a circuit with decisions where they cannot run.
/// IBM does not run fractional gates in a circuit that decides while it runs:
/// such a circuit is translated with `cz` only.
fn translate_for(program: &Program, backend: &str, device: &Device, quality: Option<&Calibration>, physical: bool, watch: &Watch) -> Result<IsaCircuit, String> {
    let simple = device.target.fractional && decides(program);
    let plain;
    let target = if simple { plain = device.with_fractional(false); &plain.target } else { &device.target };
    let isa = to_isa_watched(program, target, quality, physical, true, watch)?;
    if isa.conditionals > 0 && !device.dynamic {
        return Err(format!("{backend} does not run circuits that decide while they run (`if` on a measured bit). Pick another device, or use a controlled gate and measure at the end: `cnot q[0], q[1];` instead of `if (c[0] == 1) x q[1];`."));
    }
    Ok(isa)
}

/// What goes to `device` for `program`: the program itself when it translates
/// as it is; otherwise its classical part worked out (and, on a device that
/// decides nothing while the circuit runs, its decisions as controlled gates).
/// See `qr2_lang::device`.
fn for_device(program: &Program, backend: &str, device: &Device, quality: Option<&Calibration>, work: &Work) -> Result<(Program, IsaCircuit, Option<ForDevice>), String> {
    let watch = &work.watch;
    let first = match translate_for(program, backend, device, quality, true, watch) {
        Ok(isa) => return Ok((program.clone(), isa, None)),
        Err(e) => e,
    };
    if !decides(program) || watch.stopped() {
        return Err(first);
    }
    // When it is the classical part that does not fit, the rewrite says best why not.
    let classical = ["`int`", "`while`", "inside another `if`", "does not run circuits that decide"].iter().any(|w| first.contains(w));
    let unrolled = unroll_up_to(program, work.rounds).map_err(|why| if classical { why } else { first.clone() })?;
    if device.dynamic {
        if let Ok(isa) = translate_for(&unrolled.program, backend, device, quality, true, watch) {
            let mut unrolled = unrolled;
            if unrolled.notes.is_empty() {
                unrolled.notes.push("The decisions were written as separate `if` blocks on measured bits, so that qubits can be moved between them.".into());
            }
            return Ok((unrolled.program.clone(), isa, Some(unrolled)));
        }
    }
    let deferred = defer(unrolled)?;
    let isa = translate_for(&deferred.program, backend, device, quality, true, watch)?;
    Ok((deferred.program.clone(), isa, Some(deferred)))
}

/// The rewrite in the terms the dialog shows.
pub(crate) fn rewrite_json(notes: &[String], rewrite: Option<&ForDevice>) -> Value {
    let mut all = notes.to_vec();
    all.extend(rewrite.into_iter().flat_map(|r| r.notes.iter().cloned()));
    json!({
        "rewrites": all,
        "cut_rounds": rewrite.and_then(|r| r.cut),
        "most_rounds": qr2_lang::device::MOST_ROUNDS,
        "extra_qubits": rewrite.map_or(0, |r| r.extra_qubits),
        "extra_two_qubit_gates": rewrite.map_or(0, |r| r.extra_two_qubit_gates),
    })
}

fn target_of(creds: &Credentials, backend: &str) -> Result<Device, String> {
    if let Some(d) = TARGETS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(backend)) {
        return Ok(d.clone());
    }
    if backend.is_empty() || !backend.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err("Unknown device name.".into());
    }
    let config = api(creds, "GET", &format!("/v1/backends/{backend}/configuration"), None)?;
    let gates: Vec<&str> = config["basis_gates"].as_array().map(|g| g.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if let Some(missing) = ["cz", "rz", "sx", "x"].iter().find(|g| !gates.contains(g)) {
        return Err(format!("{backend} does not offer the `{missing}` gate. Only devices with native cz, rz, sx and x are supported for now, such as the Heron ones: pick another from the list, or the practice copy `fake_kingston`."));
    }
    let edges = config["coupling_map"].as_array().map(|pairs| pairs.iter().filter_map(|p| Some((p[0].as_u64()? as u32, p[1].as_u64()? as u32))).collect()).unwrap_or_default();
    let offers = |gate: &str| config["supported_instructions"].as_array().is_some_and(|a| a.iter().any(|v| v == gate));
    let device = Device {
        target: Arc::new(Target { n_qubits: config["n_qubits"].as_u64().unwrap_or(0) as usize, edges, fractional: false }),
        dynamic: runs_decisions(&config),
        fractional: offers("rzz") && offers("rx"),
    };
    TARGETS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(backend.to_string(), device.clone());
    Ok(device)
}

/// The latest calibration of a device, qubit by qubit.
#[derive(Clone, Debug, Default)]
pub struct DeviceCal {
    /// What the translation uses to choose qubits: the error of each `cz` and of each readout.
    pub quality: Calibration,
    /// Error of the `sx` pulse of each qubit (the `rz` are virtual: they do not fail).
    pub sx_error: Vec<f64>,
    /// Relaxation and dephasing times of each qubit, in seconds.
    pub t1: Vec<f64>,
    pub t2: Vec<f64>,
    /// Asymmetric readout: P(read 0 | was 1) and P(read 1 | was 0).
    pub read0_given1: Vec<f64>,
    pub read1_given0: Vec<f64>,
    /// Error of the fractional `rzz` of each coupling, where the device offers it.
    pub rzz_error: HashMap<(u32, u32), f64>,
    /// Duration of each `cz` and of the `sx` pulse, in seconds.
    pub cz_seconds: HashMap<(u32, u32), f64>,
    pub sx_seconds: f64,
    /// What a readout takes, in seconds.
    pub read_seconds: f64,
    /// When IBM last calibrated it (ISO-8601).
    pub updated: String,
}

static CALIBRATIONS: Mutex<Option<HashMap<String, (Instant, Arc<DeviceCal>)>>> = Mutex::new(None);

/// Converts an API value with a unit (`us`, `ns`, `ms`, `s`) to seconds.
fn seconds(value: f64, unit: &str) -> f64 {
    value * match unit {
        "ns" => 1e-9,
        "us" | "µs" | "μs" => 1e-6,
        "ms" => 1e-3,
        _ => 1.0,
    }
}

/// Readout time of a Heron device, for when the calibration does not say.
const READ_SECONDS: f64 = 1.5e-6;

fn parse_calibration(props: &Value, n_qubits: usize) -> DeviceCal {
    let mut cal = DeviceCal { sx_seconds: 24e-9, read_seconds: READ_SECONDS, updated: props["last_update_date"].as_str().unwrap_or("").to_string(), ..Default::default() };
    let field = |list: &Value, name: &str| -> Option<(f64, String)> {
        list.as_array()?.iter().find(|p| p["name"] == name).and_then(|p| Some((p["value"].as_f64()?, p["unit"].as_str().unwrap_or("").to_string())))
    };
    let qubits = props["qubits"].as_array().cloned().unwrap_or_default();
    let n = n_qubits.max(qubits.len());
    let per_qubit = |name: &str, default: f64, time: bool| -> Vec<f64> {
        (0..n).map(|q| qubits.get(q).and_then(|list| field(list, name)).map(|(v, unit)| if time { seconds(v, &unit) } else { v }).unwrap_or(default)).collect()
    };
    cal.quality.readout_error = per_qubit("readout_error", 0.02, false);
    cal.read0_given1 = per_qubit("prob_meas0_prep1", f64::NAN, false);
    cal.read1_given0 = per_qubit("prob_meas1_prep0", f64::NAN, false);
    for q in 0..n {
        // If the asymmetric figure is missing, the average readout error is used.
        if cal.read0_given1[q].is_nan() { cal.read0_given1[q] = cal.quality.readout_error[q]; }
        if cal.read1_given0[q].is_nan() { cal.read1_given0[q] = cal.quality.readout_error[q]; }
    }
    cal.t1 = per_qubit("T1", 100e-6, true);
    cal.t2 = per_qubit("T2", 100e-6, true);
    cal.sx_error = vec![3e-4; n];
    // Every qubit takes the same; if one did not, all would wait for the slowest.
    if let Some(slowest) = qubits.iter().filter_map(|list| field(list, "readout_length")).map(|(v, unit)| seconds(v, &unit)).max_by(f64::total_cmp) {
        cal.read_seconds = slowest;
    }
    for gate in props["gates"].as_array().into_iter().flatten() {
        let on: Vec<u32> = gate["qubits"].as_array().map(|q| q.iter().filter_map(|x| x.as_u64().map(|x| x as u32)).collect()).unwrap_or_default();
        let error = field(&gate["parameters"], "gate_error").map(|(v, _)| v);
        let length = field(&gate["parameters"], "gate_length").map(|(v, unit)| seconds(v, &unit));
        match (gate["gate"].as_str(), on.as_slice()) {
            (Some("cz"), [a, b]) => {
                let key = (*a.min(b), *a.max(b));
                if let Some(e) = error {
                    // The API lists each pair in both directions: keep the worse one.
                    let slot = cal.quality.cz_error.entry(key).or_insert(e);
                    *slot = slot.max(e);
                }
                if let Some(s) = length {
                    cal.cz_seconds.insert(key, s);
                }
            }
            (Some("rzz"), [a, b]) => {
                if let Some(e) = error {
                    let slot = cal.rzz_error.entry((*a.min(b), *a.max(b))).or_insert(e);
                    *slot = slot.max(e);
                }
            }
            (Some("sx"), [q]) if (*q as usize) < n => {
                if let Some(e) = error {
                    cal.sx_error[*q as usize] = e;
                }
                if let Some(s) = length {
                    cal.sx_seconds = s;
                }
            }
            _ => {}
        }
    }
    cal
}

/// The calibration of `backend` (requested again every ten minutes). If IBM
/// does not provide it, `None`: the translation goes on, without choosing qubits by quality.
fn calibration_of(creds: &Credentials, backend: &str, n_qubits: usize) -> Option<Arc<DeviceCal>> {
    if let Some((at, cal)) = CALIBRATIONS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(backend)) {
        if at.elapsed() < Duration::from_secs(600) {
            return Some(Arc::clone(cal));
        }
    }
    let props = api(creds, "GET", &format!("/v1/backends/{backend}/properties"), None).ok()?;
    if props["qubits"].as_array().is_none_or(|q| q.is_empty()) {
        return None;
    }
    let cal = Arc::new(parse_calibration(&props, n_qubits));
    CALIBRATIONS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(backend.to_string(), (Instant::now(), Arc::clone(&cal)));
    Some(cal)
}

// ───────────────────────── Practice devices ─────────────────────────

/// A copy of a real device: its connections and one day's calibration.
struct Practice {
    name: String,
    based_on: String,
    processor: String,
    taken: String,
    device: Device,
    cal: Arc<DeviceCal>,
}

const SNAPSHOTS: &[&str] = &[include_str!("practice/fake_fez.json"), include_str!("practice/fake_kingston.json")];

static PRACTICE: LazyLock<Vec<Practice>> = LazyLock::new(|| SNAPSHOTS.iter().filter_map(|text| from_snapshot(text).ok()).collect());

fn practice(backend: &str) -> Option<&'static Practice> {
    PRACTICE.iter().find(|p| p.name == backend)
}

impl Practice {
    fn listing(&self) -> Value {
        let median = |mut v: Vec<f64>| {
            v.sort_by(|a, b| a.total_cmp(b));
            v.get(v.len() / 2).copied()
        };
        json!({
            "name": self.name,
            "qubits": self.device.target.n_qubits,
            "online": true,
            "status": "practice",
            "queue": 0,
            "processor": self.processor,
            "two_qubit_error": median(self.cal.quality.cz_error.values().copied().collect()),
            "readout_error": median(self.cal.quality.readout_error.clone()),
            "practice": true,
            "based_on": self.based_on,
            "taken": self.taken,
        })
    }
}

/// Rounds to 4 significant digits: the snapshot stays small and readable.
fn sig(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return 0.0;
    }
    let scale = 10f64.powi(3 - x.abs().log10().floor() as i32);
    (x * scale).round() / scale
}

fn snapshot_json(based_on: &str, processor: &str, device: &Device, cal: &DeviceCal) -> Value {
    let n = device.target.n_qubits;
    let at = |v: &Vec<f64>, q: usize| sig(v.get(q).copied().unwrap_or(0.0));
    let mut cz: Vec<_> = cal.quality.cz_error.iter().map(|(&(a, b), &e)| (a, b, e)).collect();
    cz.sort_by_key(|&(a, b, _)| (a, b));
    let mut rzz: Vec<_> = cal.rzz_error.iter().map(|(&(a, b), &e)| (a, b, e)).collect();
    rzz.sort_by_key(|&(a, b, _)| (a, b));
    let mut edges: Vec<(u32, u32)> = device.target.edges.iter().map(|&(a, b)| (a.min(b), a.max(b))).collect();
    edges.sort_unstable();
    edges.dedup();
    json!({
        "name": format!("fake_{}", based_on.trim_start_matches("ibm_")),
        "based_on": based_on,
        "processor": processor,
        "taken": cal.updated,
        "n_qubits": n,
        "dynamic_circuits": device.dynamic,
        "fractional_gates": device.fractional,
        "sx_seconds": sig(cal.sx_seconds),
        "read_seconds": sig(cal.read_seconds),
        "coupling_map": edges.iter().map(|&(a, b)| json!([a, b])).collect::<Vec<_>>(),
        "cz": cz.iter().map(|&(a, b, e)| json!([a, b, sig(e), sig(cal.cz_seconds.get(&(a, b)).copied().unwrap_or(84e-9))])).collect::<Vec<_>>(),
        "rzz": rzz.iter().map(|&(a, b, e)| json!([a, b, sig(e)])).collect::<Vec<_>>(),
        // Per qubit: T1, T2 (s), readout error, P(0|1), P(1|0), sx error.
        "qubits": (0..n).map(|q| json!([at(&cal.t1, q), at(&cal.t2, q), at(&cal.quality.readout_error, q), at(&cal.read0_given1, q), at(&cal.read1_given0, q), at(&cal.sx_error, q)])).collect::<Vec<_>>(),
    })
}

fn from_snapshot(text: &str) -> Result<Practice, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let pair = |p: &Value| Some((p[0].as_u64()? as u32, p[1].as_u64()? as u32));
    let n = v["n_qubits"].as_u64().ok_or("no n_qubits")? as usize;
    let edges = v["coupling_map"].as_array().ok_or("no coupling_map")?.iter().filter_map(pair).collect();
    let mut cal = DeviceCal { sx_seconds: v["sx_seconds"].as_f64().unwrap_or(24e-9), read_seconds: v["read_seconds"].as_f64().unwrap_or(READ_SECONDS), updated: v["taken"].as_str().unwrap_or("").into(), ..Default::default() };
    for c in v["cz"].as_array().into_iter().flatten() {
        let (Some(key), Some(e)) = (pair(c), c[2].as_f64()) else { continue };
        cal.quality.cz_error.insert(key, e);
        cal.cz_seconds.insert(key, c[3].as_f64().unwrap_or(84e-9));
    }
    for c in v["rzz"].as_array().into_iter().flatten() {
        let (Some(key), Some(e)) = (pair(c), c[2].as_f64()) else { continue };
        cal.rzz_error.insert(key, e);
    }
    for q in v["qubits"].as_array().into_iter().flatten() {
        let f = |i: usize| q[i].as_f64().unwrap_or(0.0);
        cal.t1.push(f(0));
        cal.t2.push(f(1));
        cal.quality.readout_error.push(f(2));
        cal.read0_given1.push(f(3));
        cal.read1_given0.push(f(4));
        cal.sx_error.push(f(5));
    }
    if cal.t1.len() != n {
        return Err("the snapshot lists a different number of qubits".into());
    }
    Ok(Practice {
        name: v["name"].as_str().ok_or("no name")?.into(),
        based_on: v["based_on"].as_str().unwrap_or("").into(),
        processor: v["processor"].as_str().unwrap_or("").into(),
        taken: cal.updated.clone(),
        device: Device {
            target: Arc::new(Target { n_qubits: n, edges, fractional: false }),
            dynamic: v["dynamic_circuits"].as_bool().unwrap_or(false),
            fractional: v["fractional_gates"].as_bool().unwrap_or(false),
        },
        cal: Arc::new(cal),
    })
}

/// A practice copy of `backend` as it is today: `oxid-qr2d ibm-snapshot ibm_kingston`.
pub fn snapshot(backend: &str) -> Result<String, String> {
    let creds = credentials()?;
    let device = target_of(&creds, backend)?;
    let props = api(&creds, "GET", &format!("/v1/backends/{backend}/properties"), None)?;
    let cal = parse_calibration(&props, device.target.n_qubits);
    let list = api(&creds, "GET", "/v1/backends", None)?;
    let entry = list["devices"].as_array().and_then(|d| d.iter().find(|d| d["name"] == backend)).cloned().unwrap_or(Value::Null);
    let processor = format!("{} r{}", entry["processor_type"]["family"].as_str().unwrap_or("?"), entry["processor_type"]["revision"].as_str().unwrap_or("?"));
    Ok(one_per_line(&snapshot_json(backend, &processor, &device, &cal)))
}

/// JSON with one key, one coupling and one qubit per line, so that a new
/// snapshot reads well in a diff.
fn one_per_line(v: &Value) -> String {
    let Some(fields) = v.as_object() else { return v.to_string() };
    let body: Vec<String> = fields
        .iter()
        .map(|(key, value)| match value.as_array() {
            Some(items) if items.iter().all(Value::is_array) => {
                let rows: Vec<String> = items.iter().map(|i| format!("    {i}")).collect();
                format!("  {}: [\n{}\n  ]", json!(key), rows.join(",\n"))
            }
            _ => format!("  {}: {value}", json!(key)),
        })
        .collect();
    format!("{{\n{}\n}}", body.join(",\n"))
}

/// The device and its calibration: a practice copy, or the real one through the account.
fn device_for(backend: &str) -> Result<(Device, Option<Arc<DeviceCal>>), String> {
    if let Some(p) = practice(backend) {
        return Ok((p.device.clone(), Some(Arc::clone(&p.cal))));
    }
    let creds = credentials()?;
    let device = target_of(&creds, backend)?;
    let cal = calibration_of(&creds, backend, device.target.n_qubits);
    Ok((device, cal))
}

/// Compiles for hardware: everything in gates on at most two qubits, no fusion.
/// The `ui` panels of a program do not travel to the device, and the dialog
/// only sends the `.qr2`: each file a panel asks for is a stand-in. It cannot
/// be empty, because the compiler refuses a panel without HTML.
pub(crate) fn no_panel(_: &str) -> Option<String> {
    Some("<!-- panels are not sent to the device -->".into())
}

/// The results of a run are kept in 64 bits.
pub(crate) const TOO_MANY_BITS: &str = "Programs with more than 64 classical bits cannot be sent yet. Measure only the qubits you need, for example `creg c[2]; measure q[0] -> c[0]; measure q[1] -> c[1];`.";

/// Compiled as a device needs it. How many qubits fit is not decided here: each
/// device says so when the program is translated for it.
pub(crate) fn compile_for_hardware(source: &str, params: &[(String, f64)]) -> Result<Program, String> {
    let env = CompileEnv { params, assets: Some(&no_panel) };
    let options = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096, ..CompileOptions::exact() };
    compile_with(source, &options, env).map_err(|d| format!("Line {}: {}", d.line, d.msg))
}

/// Error of the couplings the circuit uses, each as many times as it is used.
fn mean_cz(isa: &IsaCircuit, quality: &Calibration) -> Option<f64> {
    let known: Vec<(f64, f64)> = isa.couplings.iter().filter_map(|&(a, b, k)| Some((quality.cz(a, b)?, k as f64))).collect();
    let gates: f64 = known.iter().map(|x| x.1).sum();
    (gates > 0.0).then(|| known.iter().map(|x| x.0 * x.1).sum::<f64>() / gates)
}

fn summary(program: &Program, isa: &IsaCircuit, backend: &str, cal: Option<&DeviceCal>) -> Value {
    // How good the chosen qubits are, against what is typical of the chip.
    let quality = cal.map(|cal| {
        let median = |mut v: Vec<f64>| {
            v.sort_by(|a, b| a.total_cmp(b));
            v.get(v.len() / 2).copied()
        };
        let mean = |v: Vec<f64>| if v.is_empty() { None } else { Some(v.iter().sum::<f64>() / v.len() as f64) };
        json!({
            "cz_error": mean_cz(isa, &cal.quality),
            "readout_error": mean(isa.read.iter().filter_map(|q| cal.quality.readout(*q)).collect()),
            "device_cz_error": median(cal.quality.cz_error.values().copied().collect()),
            "device_readout_error": median(cal.quality.readout_error.clone()),
            "calibrated": cal.updated,
        })
    });
    json!({
        "quality": quality,
        "backend": backend,
        "qubits": program.n_qubits,
        "physical": isa.physical,
        "two_qubit_gates": isa.two_qubit_gates,
        "fractional_gates": isa.fractional_gates,
        "one_qubit_pulses": isa.one_qubit_pulses,
        "two_qubit_depth": isa.two_qubit_depth,
        "swaps": isa.swaps,
        "measurements": isa.measurements,
        "mid_measurements": isa.mid_measurements,
        "conditionals": isa.conditionals,
    })
}

/// Median errors of `device`, or typical ones of today's chips if it does not say.
fn errors_of(cal: Option<&DeviceCal>) -> Errors {
    let median = |mut v: Vec<f64>| {
        v.sort_by(|a, b| a.total_cmp(b));
        v.get(v.len() / 2).copied()
    };
    let known = cal.and_then(|c| Some((median(c.quality.cz_error.values().copied().collect())?, median(c.quality.readout_error.clone())?)));
    let (two, readout) = known.unwrap_or((0.003, 0.01));
    Errors { two, readout, typical: known.is_none() }
}

/// Translates the program for `backend` without submitting it, however long it takes.
pub fn prepare(source: &str, params: &[(String, f64)], backend: &str, expectation: bool, fractional: bool) -> Result<Value, String> {
    prepare_with_ticket(source, params, backend, expectation, fractional, true, "", 0)
}

/// Translates the program for `backend` without submitting it: what the IDE shows before confirming.
/// For `expectation` values, without its final measurements (the Estimator reads the observables).
/// With `fractional`, `rzz` and `rx` are used where the device offers them.
///
/// First it is estimated. When it is long and its answer would be noise, it is
/// not translated unless `anyway`: the answer is `{held: true, estimate, …}`.
/// A `while` without a limit is written out `rounds` times (0: the usual ones).
#[allow(clippy::too_many_arguments)]
pub fn prepare_with_ticket(source: &str, params: &[(String, f64)], backend: &str, expectation: bool, fractional: bool, anyway: bool, ticket: &str, rounds: usize) -> Result<Value, String> {
    with_ticket(ticket, qr2_lang::watch::STOPPED, rounds, |work| prepare_work(source, params, backend, expectation, fractional, anyway, work))
}

#[allow(clippy::too_many_arguments)]
fn prepare_work(source: &str, params: &[(String, f64)], backend: &str, expectation: bool, fractional: bool, anyway: bool, work: &Work) -> Result<Value, String> {
    let (size, listed) = work::measure(source, params)?;
    let (offered, cal) = device_for(backend)?;
    if size.qubits > offered.target.n_qubits {
        return Err(format!("The program needs {} qubits and this device has {}. Make its registers smaller, for example `qreg q[{}];`.", size.qubits, offered.target.n_qubits, offered.target.n_qubits));
    }
    let errors = errors_of(cal.as_deref());
    let readouts = if expectation { 0 } else { size.measurements };
    let estimate = work::outlook(size.two_qubit_gates(false), readouts, Some(errors));
    let too_long = fits(&size, 1).err();
    if too_long.is_some() || (work::hold(&estimate) && !anyway) {
        return Ok(json!({"held": true, "backend": backend, "qubits": size.qubits, "two_qubit_depth": size.depth, "estimate": estimate, "too_long": too_long, "params": listed}));
    }
    let _turn = work.turn(&size)?;
    let watch = &work.watch;
    let mut program = compile_for_hardware(source, params)?;
    let device = offered.with_fractional(fractional);
    let quality = cal.as_deref().map(|c| &c.quality);
    let (mut notes, mut rewrite) = (Vec::new(), None);
    let isa = if expectation {
        program = crate::estimator::without_measurements(&program)?;
        to_isa_watched(&program, &device.target, quality, true, false, watch)?
    } else {
        notes.extend(measure_everything(&mut program));
        if program.n_clbits > 64 {
            return Err(TOO_MANY_BITS.into());
        }
        let (sent, isa, r) = for_device(&program, backend, &device, quality, work)?;
        rewrite = r;
        program.n_qubits = sent.n_qubits;
        isa
    };
    let mut out = summary(&program, &isa, backend, cal.as_deref());
    for (k, v) in rewrite_json(&notes, rewrite.as_ref()).as_object().into_iter().flatten() {
        out[k] = v.clone();
    }
    // Now with the swaps, and with the errors of the qubits chosen.
    let two = cal.as_deref().and_then(|c| mean_cz(&isa, &c.quality)).unwrap_or(errors.two);
    out["estimate"] = work::outlook(isa.two_qubit_gates as u64, if expectation { 0 } else { isa.measurements as u64 }, Some(Errors { two, ..errors }));
    out["qasm"] = json!(work::excerpt(&isa.qasm));
    out["fractional_offered"] = json!(offered.fractional);
    // What can be swept: the program's `param`s and the value each has now.
    out["params"] = listed;
    Ok(out)
}

/// Classical bits as text, with `c[0]` on the right (same as the IDE).
pub(crate) fn bit_string(value: u64, n: usize) -> String {
    (0..n).rev().map(|i| if (value >> i) & 1 == 1 { '1' } else { '0' }).collect()
}

/// Would repeating the whole simulation `shots` times take too long?
/// The program's own bits in a run of its translated circuit read back:
/// each `reset` there adds a hidden register (`_reset`) before the array `c`.
/// With a `readout`, those bits are the hidden ones of a rewritten circuit.
fn program_bits(native: &Program, readout: Option<&Readout>) -> impl Fn(u64) -> u64 {
    let (start, size) = native.cregs.iter().find(|r| r.name == "c").map_or((0, 64), |r| (r.start, r.size));
    let mask = u64::MAX.checked_shr(64 - size.min(64)).unwrap_or(0);
    let readout = readout.cloned();
    move |bits| {
        let own = (bits >> start) & mask;
        readout.as_ref().map_or(own, |r| r.program_bits(own))
    }
}

/// Adds up the counts of outcomes that became the same once hidden bits were dropped.
fn merge(counts: impl Iterator<Item = (String, u64)>) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for (bits, n) in counts {
        *out.entry(bits).or_insert(0) += n;
    }
    out
}

pub(crate) fn too_much_work(program: &Program, shots: u64) -> bool {
    (program.ops.len() as f64) * (shots as f64) * (1u64 << program.n_qubits.min(40)) as f64 > 4e10
}

/// Of two simulations, how the less exact one was done.
pub(crate) fn less_exact(a: Option<Approximate>, b: Option<Approximate>) -> Option<Approximate> {
    match (a, b) {
        (Some(a), Some(b)) => Some(Approximate { runs: a.runs.min(b.runs), kept: a.kept.min(b.kept), whole: a.whole && b.whole }),
        (a, b) => a.or(b),
    }
}

/// Too long to even translate again for a simulation that would not be done.
fn hopeless(program: &Program, shots: u64) -> bool {
    program.ops.len() > 200_000 && too_much_work(program, shots)
}

/// The same, on the ideal simulator: the reference the device is compared against.
pub(crate) fn ideal_counts(source: &str, params: &[(String, f64)], shots: u64, stop: &AtomicBool) -> BTreeMap<String, u64> {
    let options = CompileOptions { max_qubits: work::WHOLE_QUBITS, ..CompileOptions::exact() };
    let whole = compile_with(source, &options, CompileEnv { params, assets: Some(&no_panel) }).ok().map(|mut program| {
        // A program that measures nothing is measured whole on the device too.
        measure_everything(&mut program);
        program
    });
    // One simulation is enough if everything is measured at the end.
    let whole = whole.filter(|p| qr2_engine::terminal_measurements(p).is_some() || !too_much_work(p, shots));
    let Some(program) = whole else {
        let Ok(mut program) = compile_for_hardware(source, params) else { return BTreeMap::new() };
        measure_everything(&mut program);
        let n = program.n_clbits;
        if n > 64 || hopeless(&program, shots) {
            return BTreeMap::new();
        }
        return work::large_ideal_counts(program, shots, stop).into_iter().map(|(bits, count)| (bit_string(bits, n), count)).collect();
    };
    let n = program.n_clbits;
    let report = qr2_engine::run_shots_unless(&Arc::new(program), qr2_engine::BackendKind::ExactSoa, &qr2_engine::EngineConfig::default(), None, 7, shots, 0, crate::system::default_guard_bytes(), stop);
    report.map(|r| r.counts.into_iter().map(|(bits, count)| (bit_string(bits, n), count)).collect()).unwrap_or_default()
}

/// Median error rates that IBM publishes for `backend`: (two-qubit, readout).
fn device_rates(creds: &Credentials, backend: &str) -> Option<(f64, f64)> {
    let list = api(creds, "GET", "/v1/backends", None).ok()?;
    let device = list["devices"].as_array()?.iter().find(|d| d["name"] == backend)?;
    let metric = |name: &str| device["performance_metrics"][name]["value"].as_f64();
    Some((metric("two_q_error_median")?, metric("readout_error_median")?))
}

/// Simulates HERE the same native circuit the device receives, with a
/// noise model built from its published rates.
///
/// It is a rough approximation, and it is worth knowing what it leaves out: it
/// uses the chip median (not the calibration of each qubit), treats every error
/// as depolarization, and does not model the loss of state while a qubit
/// waits (T1/T2) or the crosstalk between neighbors. It is useful to see whether
/// the device's result is "the expected noise" or something worse.
///
/// The `rz` are virtual on the hardware (they do not fail) but here they count
/// as gates; that is why the error of a qubit is spread out: a real `sx` pulse
/// comes with, on average, two `rz`.
fn model_counts(program: &Program, isa_virtual: &str, readout: Option<&Readout>, rates: (f64, f64), shots: u64, stop: &AtomicBool) -> BTreeMap<String, u64> {
    let (two_qubit, misread) = rates;
    let noise = qr2_engine::NoiseModel { p1: two_qubit / 10.0 / 3.0, p2: two_qubit, readout: misread, damping: 0.0 };
    let options = CompileOptions { max_qubits: 26, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let Ok(native) = compile_with(isa_virtual, &options, CompileEnv::default()) else { return BTreeMap::new() };
    if too_much_work(&native, shots) {
        return BTreeMap::new();
    }
    let n = program.n_clbits;
    let read = program_bits(&native, readout);
    let report = qr2_engine::run_shots_unless(&Arc::new(native), qr2_engine::BackendKind::ExactSoa, &qr2_engine::EngineConfig::default(), Some(noise), 11, shots, 0, crate::system::default_guard_bytes(), stop);
    report.map(|r| merge(r.counts.into_iter().map(|(bits, count)| (bit_string(read(bits), n), count)))).unwrap_or_default()
}

/// The noise of each operation of the native circuit, according to the
/// calibration of the physical qubits it was given (`physical[i]` is qubit `q[i]`).
///
/// What it models: the energy and the phase each qubit loses with time (T1, T2),
/// both in the gates and while it waits; the rest of the error of each `cz` and of
/// each `sx`/`x` pulse as a random Pauli (the `rz` are virtual and do not fail), so
/// that each gate errs as much as its calibration says; and readout, with its two
/// different probabilities and the time it takes when it is not the last thing.
/// What it does NOT model: crosstalk between neighbors, leakage out of |0>/|1>,
/// coherent errors, or the time the control electronics take to decide an `if`.
fn model_sites(native: &Program, physical: &[u32], cal: &DeviceCal) -> Vec<qr2_engine::SiteNoise> {
    use qr2_engine::{Decay, SiteNoise};
    use qr2_lang::{Flow, OpKind};
    let phys = |q: u32| physical.get(q as usize).copied().unwrap_or(q);
    let times = |q: u32| (cal.t1.get(phys(q) as usize).copied().unwrap_or(100e-6), cal.t2.get(phys(q) as usize).copied().unwrap_or(100e-6));
    // Probability of a random Pauli that, on top of what the qubits decay in
    // `seconds`, gives a gate its average error.
    let rest = |qubits: &[u32], seconds: f64, error: f64| -> f64 {
        let size = (1u32 << qubits.len()) as f64;
        let decay: f64 = qubits.iter().map(|q| {
            let (t1, t2) = times(*q);
            1.0 + (-seconds / t1.max(1e-9)).exp() + 2.0 * (-seconds / t2.clamp(1e-9, 2.0 * t1.max(1e-9))).exp()
        }).product();
        let wanted = size * ((size + 1.0) * (1.0 - error) - 1.0);
        ((1.0 - (wanted - 1.0) / (decay - 1.0)) * (1.0 - 1.0 / (size * size))).clamp(0.0, 1.0)
    };
    let n = native.n_qubits;
    // When each qubit is free, and up to when its decay is already accounted for.
    let (mut free, mut paid) = (vec![0.0f64; n], vec![0.0f64; n]);
    // A qubit that has not done anything yet is in |0>: waiting does not harm it.
    let mut started = vec![false; n];
    // The qubits of an operation start together: those that arrive early wait.
    let meet = |qubits: &[u32], not_before: f64, seconds: f64, site: &mut SiteNoise, free: &mut Vec<f64>, paid: &mut Vec<f64>, started: &mut Vec<bool>, reading: bool| {
        let start = qubits.iter().map(|q| free[*q as usize]).fold(not_before, f64::max);
        for &q in qubits {
            let k = q as usize;
            if started[k] && start > paid[k] {
                let (t1, t2) = times(q);
                site.decay.push((q, Decay::during(start - paid[k], t1, t2)));
            }
            started[k] = true;
            free[k] = start + seconds;
            // What it decays while it is read is already in the readout error.
            paid[k] = if reading { start + seconds } else { start };
        }
    };
    let last_gate = native.ops.iter().rposition(|op| op.is_unitary() || op.is_classical()).unwrap_or(0);
    // Until `until`, each of these qubits waits: what it decays goes in `site`.
    let wait = |until: &[f64], free: &mut Vec<f64>, paid: &mut Vec<f64>, started: &[bool], site: &mut SiteNoise| {
        for q in 0..n {
            if started[q] && until[q] > paid[q] {
                let (t1, t2) = times(q as u32);
                site.decay.push((q as u32, Decay::during(until[q] - paid[q], t1, t2)));
                paid[q] = until[q];
            }
            free[q] = free[q].max(until[q]);
        }
    };
    // The open blocks: how things were at their start, and at the end of the
    // first branch with the operation that ends it.
    type Clock = (Vec<f64>, Vec<f64>);
    let mut blocks: Vec<(Clock, Option<(usize, Clock)>)> = Vec::new();
    // End of the latest readout: whoever depends on it waits for it.
    let mut known = 0.0f64;
    let mut closing = None;
    // `rzz` arriving as `cx · rz · cx`: pairs whose first `cx` was seen.
    let mut open_rzz = std::collections::HashSet::new();
    let mut sites: Vec<SiteNoise> = Vec::with_capacity(native.ops.len());
    for (at, op) in native.ops.iter().enumerate() {
        let mut site = SiteNoise::default();
        let not_before = if !blocks.is_empty() || op.cond.is_some() { known } else { 0.0 };
        match &op.kind {
            // Only one branch runs, so each accounts for its own time: what came before
            // goes on the `if`, and each branch ends with its qubits up to date.
            OpKind::Flow { kind: Flow::If | Flow::While, .. } => {
                let until: Vec<f64> = free.iter().map(|t| t.max(known)).collect();
                wait(&until, &mut free, &mut paid, &started, &mut site);
                blocks.push(((free.clone(), paid.clone()), None));
            }
            OpKind::Flow { kind: Flow::Else, .. } => {
                if let Some((start, first)) = blocks.last_mut() {
                    *first = Some((at, (std::mem::replace(&mut free, start.0.clone()), std::mem::replace(&mut paid, start.1.clone()))));
                }
            }
            OpKind::Flow { kind: Flow::EndIf | Flow::EndWhile, .. } => {
                let first = blocks.pop().and_then(|b| b.1);
                // Both branches take as long as the longer one.
                let until: Vec<f64> = (0..n).map(|q| first.as_ref().map_or(free[q], |(_, c)| free[q].max(c.0[q]))).collect();
                if let Some((end, (mut free, mut paid))) = first {
                    wait(&until, &mut free, &mut paid, &started, &mut sites[end]);
                }
                wait(&until, &mut free, &mut paid, &started, &mut site);
            }
            OpKind::Gate { m, target, controls, .. } => match controls.as_slice() {
                [] if m[0][1].norm_sqr() < 1e-18 && m[1][0].norm_sqr() < 1e-18 => {} // `rz`: virtual
                [] => {
                    let error = cal.sx_error.get(phys(*target) as usize).copied().unwrap_or(3e-4);
                    site.depolarize = rest(&[*target], cal.sx_seconds, error);
                    meet(&[*target], not_before, cal.sx_seconds, &mut site, &mut free, &mut paid, &mut started, false);
                }
                [c] => {
                    let (a, b) = (phys(*c), phys(*target));
                    let key = (a.min(b), a.max(b));
                    // A native `cz` is a controlled Z. A controlled X only comes
                    // from an `rzz` (`cx · rz · cx`): its error counts once, on the first.
                    let from_rzz = (m[0][1] - qr2_lang::math::C64::ONE).abs() < 1e-9;
                    if from_rzz && !open_rzz.insert(key) {
                        open_rzz.remove(&key);
                    } else {
                        let error = if from_rzz { cal.rzz_error.get(&key).copied().or(cal.quality.cz(a, b)) } else { cal.quality.cz(a, b) };
                        let seconds = cal.cz_seconds.get(&key).copied().unwrap_or(84e-9);
                        site.depolarize = rest(&[*c, *target], seconds, error.unwrap_or(0.003));
                        meet(&[*c, *target], not_before, seconds, &mut site, &mut free, &mut paid, &mut started, false);
                    }
                }
                _ => {}
            },
            OpKind::Measure { q, .. } => {
                // The readouts at the end happen together, when the last gate is done.
                let end = if at > last_gate { *closing.get_or_insert_with(|| free.iter().copied().fold(0.0, f64::max)) } else { not_before };
                meet(&[*q], end, cal.read_seconds, &mut site, &mut free, &mut paid, &mut started, true);
                known = known.max(free[*q as usize]);
                let p = phys(*q) as usize;
                site.flip = [cal.read1_given0.get(p).copied().unwrap_or(0.01), cal.read0_given1.get(p).copied().unwrap_or(0.01)];
            }
            _ => {}
        }
        sites.push(site);
    }
    sites
}

/// Simulates the native circuit here with the calibrated noise of its qubits,
/// for `seconds` at most when it is a large one (see [`work::noisy_counts`]).
#[allow(clippy::too_many_arguments)]
fn calibrated_counts(program: &Program, isa_virtual: &IsaCircuit, readout: Option<&Readout>, cal: &DeviceCal, shots: u64, seconds: f64, stop: &AtomicBool) -> (BTreeMap<String, u64>, Option<Approximate>) {
    let options = CompileOptions { max_qubits: 4096, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let Ok(native) = compile_with(&isa_virtual.qasm, &options, CompileEnv::default()) else { return Default::default() };
    let sites = model_sites(&native, &isa_virtual.physical, cal);
    let n = program.n_clbits;
    let read = program_bits(&native, readout);
    let (counts, approximate) = work::noisy_counts(native, &sites, shots, seconds, stop);
    (merge(counts.into_iter().map(|(bits, count)| (bit_string(read(bits), n), count))), approximate)
}

/// Seconds since 1970 as an ISO-8601 date (UTC), without dependencies.
pub(crate) fn iso_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Howard Hinnant's civil algorithm (days → year-month-day).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

const STOPPED: &str = "Stopped. Nothing was sent to IBM.";

/// Stops the local part of the work with that ticket.
pub fn stop(ticket: &str) -> Result<Value, String> {
    work::stop(ticket, "IBM")
}

/// [`submit`], in a way that [`stop`] can interrupt with the same `ticket`.
/// With `observables`, an Estimator job: their expectation values.
/// With `sweep` (a `param` name and its values), one circuit per value travels in the same job.
#[allow(clippy::too_many_arguments)]
pub fn submit_with_ticket(source: &str, params: &[(String, f64)], backend: &str, shots: u64, max_seconds: u64, mitigation: Mitigation, title: &str, local: bool, ticket: &str, observables: &str, sweep: Option<(String, Vec<f64>)>, rounds: usize) -> Result<Value, String> {
    with_ticket(ticket, STOPPED, rounds, |work| {
        if observables.trim().is_empty() {
            submit(source, params, backend, shots, max_seconds, mitigation, title, local, work, sweep.as_ref())
        } else {
            submit_estimator(source, params, backend, shots, max_seconds, mitigation, title, local, work, observables, sweep.as_ref())
        }
    })
}

/// One value of the swept parameter (or the only one, without a sweep): what
/// was sent for it and what is known about it.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SweepPoint {
    pub value: f64,
    pub physical: Vec<u32>,
    pub two_qubit_gates: usize,
    pub two_qubit_depth: usize,
    #[serde(default)]
    pub fractional_gates: usize,
    pub swaps: usize,
    /// What this circuit measures, when it is not what the job's first one does
    /// (a job made elsewhere may carry different circuits).
    #[serde(default)]
    pub cregs: Vec<(String, u32, u32)>,
    #[serde(default)]
    pub observables: Vec<String>,
    /// Error rates of the qubits chosen for this one: (two-qubit, readout).
    #[serde(default)]
    pub model_rates: Option<(f64, f64)>,
    /// Counts: ideal, the local model, and the device once it has finished.
    #[serde(default)]
    pub ideal: BTreeMap<String, u64>,
    #[serde(default)]
    pub model: BTreeMap<String, u64>,
    #[serde(default)]
    pub counts: Option<BTreeMap<String, u64>>,
    /// Expectation values, one per observable: exact, the model, corrected, and the device.
    #[serde(default)]
    pub exact: Vec<f64>,
    #[serde(default)]
    pub model_values: Vec<f64>,
    #[serde(default)]
    pub model_corrected: Vec<f64>,
    #[serde(default)]
    pub device: Option<Vec<f64>>,
    #[serde(default)]
    pub device_std: Option<Vec<f64>>,
}

/// A parameter of the program run at several values, all in one job: one
/// circuit (a "pub") per value, so the queue is waited for once.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Sweep {
    pub name: String,
    pub points: Vec<SweepPoint>,
}

/// The most values one sweep may have.
pub const MAX_SWEEP: usize = 25;

/// The parameters for each value of a sweep (or just `params`, without one).
pub(crate) fn sweep_params(source: &str, params: &[(String, f64)], sweep: Option<&(String, Vec<f64>)>) -> Result<Vec<(f64, Vec<(String, f64)>)>, String> {
    let Some((name, values)) = sweep else { return Ok(vec![(f64::NAN, params.to_vec())]) };
    if !(2..=MAX_SWEEP).contains(&values.len()) {
        return Err(format!("A sweep takes between 2 and {MAX_SWEEP} values."));
    }
    if values.iter().any(|v| !v.is_finite()) {
        return Err("Every value of the sweep must be a number.".into());
    }
    let program = compile_for_hardware(source, params)?;
    if !program.params.iter().any(|p| &p.name == name) {
        return Err(format!("This program has no `param {name}` to sweep. Declare it at the top, `param {name} = 1.0;`, and use it in a gate, `ry({name}) q[0];`."));
    }
    Ok(values.iter().map(|&v| {
        let mut at: Vec<(String, f64)> = params.iter().filter(|(k, _)| k != name).cloned().collect();
        at.push((name.clone(), v));
        (v, at)
    }).collect())
}

/// The name of a job that only ran here: the time, and a number of its own for
/// two that start together.
pub(crate) fn local_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("local-{now}-{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

/// Leaves the list with [`MAX_JOBS`] at most: the oldest go first, but never one
/// that is still waiting or running, which could not be followed any more.
pub(crate) fn trim_jobs<T>(jobs: &mut Vec<T>, job: impl Fn(&T) -> &JobRecord) {
    while jobs.len() > MAX_JOBS {
        let Some(at) = jobs.iter().skip(1).rposition(|j| job(j).local || is_final(&job(j).status)) else { return };
        jobs.remove(at + 1);
    }
}

/// Submits the program to `backend` (uses up the instance's compute time)
/// or, with `local`, only simulates it here with that device's noise.
/// With a `sweep`, one circuit per value travels in the same job.
#[allow(clippy::too_many_arguments)]
fn submit(source: &str, params: &[(String, f64)], backend: &str, shots: u64, max_seconds: u64, mitigation: Mitigation, title: &str, local: bool, work: &Work, sweep: Option<&(String, Vec<f64>)>) -> Result<Value, String> {
    if practice(backend).is_some() && !local {
        return Err(format!("{backend} is a practice copy of a real device: it can only be simulated here. Connect an IBM account to run on the real one."));
    }
    // A practice device needs no account.
    let creds = if practice(backend).is_some() { None } else { Some(credentials()?) };
    if !(1..=100_000).contains(&shots) {
        return Err("Shots must be between 1 and 100,000.".into());
    }
    if !(1..=MAX_SECONDS).contains(&max_seconds) {
        return Err(format!("The time limit must be between 1 and {MAX_SECONDS} seconds."));
    }
    let runs = sweep_params(source, params, sweep)?;
    let (size, _) = work::measure(source, &runs[0].1)?;
    fits(&size, runs.len())?;
    let (device, cal) = device_for(backend)?;
    let device = device.with_fractional(mitigation.fractional);
    let quality = cal.as_deref().map(|c| &c.quality);
    let mut first: Option<(Program, IsaCircuit, Option<Readout>)> = None;
    let mut points = Vec::new();
    let mut circuits = Vec::new();
    let (mut rates, mut calibrated, mut approximate) = (None, false, None);
    for (value, at) in &runs {
        let mut program = compile_for_hardware(source, at)?;
        measure_everything(&mut program);
        if program.n_clbits > 64 {
            return Err(TOO_MANY_BITS.into());
        }
        let turn = work.turn(&size)?;
        let (sent, isa, rewrite) = for_device(&program, backend, &device, quality, work)?;
        let readout = rewrite.map(|r| r.readout);
        if let Some((p, _, r)) = &first {
            if p.n_clbits != program.n_clbits {
                return Err(format!("At {} = {value} the program has a different number of classical bits: every value of a sweep must measure the same bits. Sweep an angle, as in `ry(theta) q[0];`, not a size.", sweep.map_or("", |s| &s.0)));
            }
            if *r != readout {
                return Err(format!("At {} = {value} the program had to be rewritten differently for the device: sweep a parameter that does not change its decisions, or send each value on its own.", sweep.map_or("", |s| &s.0)));
            }
        }
        // The same circuit with `q[i]` names, to simulate it here with noise.
        // With per-qubit calibration, the model uses the rates of the chosen
        // qubits; if IBM did not provide it, the chip medians.
        let virtual_isa = if !hopeless(&sent, shots) { translate_for(&sent, backend, &device, quality, false, &work.watch).ok() } else { None };
        drop(turn);
        work.check()?;
        work.watch.begin(Stage::Simulating, 0, 0);
        let mean = |v: Vec<f64>| if v.is_empty() { None } else { Some(v.iter().sum::<f64>() / v.len() as f64) };
        let model = match (&virtual_isa, cal.as_deref()) {
            (Some(v), Some(cal)) => {
                let two = mean_cz(&isa, &cal.quality);
                let read = mean(isa.read.iter().filter_map(|q| cal.quality.readout(*q)).collect());
                rates = read.map(|r| (two.unwrap_or(0.0), r));
                calibrated = true;
                let (counts, how) = calibrated_counts(&program, v, readout.as_ref(), cal, shots, work::NOISY_SECONDS / runs.len().min(10) as f64, &work.watch.stop);
                approximate = less_exact(approximate, how);
                counts
            }
            (Some(v), None) => {
                let median = creds.as_ref().and_then(|creds| device_rates(creds, backend));
                rates = median;
                median.map(|r| model_counts(&program, &v.qasm, readout.as_ref(), r, shots, &work.watch.stop)).unwrap_or_default()
            }
            _ => BTreeMap::new(),
        };
        // Everything that takes time comes before the job is sent: from then on it
        // costs money, and it has to be written down at once.
        work.check()?;
        let ideal = ideal_counts(source, at, shots, &work.watch.stop);
        work.check()?;
        points.push(SweepPoint { value: *value, physical: isa.physical.clone(), two_qubit_gates: isa.two_qubit_gates, two_qubit_depth: isa.two_qubit_depth, fractional_gates: isa.fractional_gates, swaps: isa.swaps, ideal, model, model_rates: rates, ..Default::default() });
        circuits.push(isa.clone());
        if first.is_none() {
            first = Some((Program { n_qubits: sent.n_qubits, ..program }, isa, readout));
        }
    }
    let (program, isa, readout) = first.ok_or("Nothing to send.")?;
    work.commit()?;
    // What the circuits cannot take is left out of them all.
    let worst = circuits.iter().max_by_key(|c| (c.conditionals, c.fractional_gates + c.fractional_pulses, c.mid_measurements)).unwrap_or(&isa).clone();
    let (options, applied) = sampler_options(if local { Mitigation::default() } else { mitigation }, &IsaCircuit { mid_measurements: circuits.iter().any(|c| c.mid_measurements), ..worst });
    let id = if local {
        if points.iter().any(|p| p.model.is_empty()) {
            return Err("This program is too large to simulate here with the device's noise: its qubits get too entangled, or a single run takes too long. Try with fewer qubits or gates.".into());
        }
        local_id()
    } else {
        let pubs: Vec<Value> = circuits.iter().map(|c| json!([c.qasm, Value::Null, shots])).collect();
        let body = job_body(backend, pubs, max_seconds, options);
        let creds = creds.as_ref().ok_or("Connect an IBM account first.")?;
        let answer = api(creds, "POST", "/v1/jobs", Some(&body))?;
        answer["id"].as_str().ok_or("IBM accepted the job but returned no identifier.")?.to_string()
    };
    let single = sweep.is_none();
    let record = JobRecord {
        id: id.clone(),
        model: if single { points[0].model.clone() } else { BTreeMap::new() },
        model_rates: rates,
        model_calibrated: calibrated,
        approximate,
        local,
        backend: backend.to_string(),
        title: title.chars().take(80).collect(),
        created: iso_now(),
        shots,
        n_clbits: program.n_clbits,
        cregs: program.cregs.iter().map(|r| (r.name.clone(), r.start, r.size)).collect(),
        qubits: program.n_qubits,
        physical: isa.physical.clone(),
        two_qubit_gates: isa.two_qubit_gates,
        fractional_gates: isa.fractional_gates,
        two_qubit_depth: isa.two_qubit_depth,
        swaps: isa.swaps,
        ideal: if single { points[0].ideal.clone() } else { BTreeMap::new() },
        status: if local { "Simulated".into() } else { "Queued".into() },
        counts: None,
        error: None,
        max_seconds,
        used_seconds: None,
        estimated_seconds: None,
        mitigation: applied,
        estimator: None,
        sweep: sweep.map(|(name, _)| Sweep { name: name.clone(), points }),
        imported: false,
        readout,
    };
    store_new(&record, local)?;
    Ok(job_json(&record))
}

/// Writes a new job at the top of the list. A job already at IBM that could not be written down is reported with its id.
fn store_new(record: &JobRecord, local: bool) -> Result<(), String> {
    // The unit tests simulate on practice devices: they never touch the user's list.
    if cfg!(test) {
        return Ok(());
    }
    let _guard = locked(&STORE);
    let mut jobs = load_jobs();
    jobs.insert(0, record.clone());
    trim_jobs(&mut jobs, |j| j);
    if let (Err(e), false) = (save_jobs(&jobs), local) {
        return Err(format!("The job is running at IBM as {}, but it could not be added to the list here: {e}. Write that identifier down to look for it in IBM Quantum Platform.", record.id));
    }
    Ok(())
}

/// What is posted to IBM for one job. `cost` is the time limit: IBM cancels
/// the job if the device works on it for longer.
fn job_body(backend: &str, pubs: Vec<Value>, max_seconds: u64, options: Value) -> Value {
    json!({
        "program_id": "sampler",
        "backend": backend,
        "cost": max_seconds,
        "params": {"pubs": pubs, "options": options, "version": 2},
    })
}

/// The Sampler options for what was asked, and in words what was applied.
/// Readouts in the middle of a circuit cannot be twirled: then only the gates
/// are. A circuit that decides while it runs takes neither option.
fn sampler_options(asked: Mitigation, isa: &IsaCircuit) -> (Value, Vec<String>) {
    let mut options = serde_json::Map::new();
    let mut applied = Vec::new();
    if isa.conditionals > 0 {
        if asked.twirling || asked.dd {
            applied.push("none (IBM applies neither twirling nor dynamical decoupling to circuits that decide while they run)".into());
        }
        return (Value::Object(options), applied);
    }
    if asked.twirling {
        let measure = !isa.mid_measurements;
        // IBM does not twirl the gates of a circuit with fractional gates (`rzz`, `rx`).
        let gates = isa.fractional_gates + isa.fractional_pulses == 0;
        options.insert("twirling".into(), json!({"enable_gates": gates, "enable_measure": measure}));
        applied.push(match (gates, measure) {
            (true, true) => "twirling of gates and readouts".into(),
            (true, false) => "twirling of gates (readouts in the middle of the circuit are not twirled)".into(),
            (false, true) => "twirling of readouts (gates are not twirled in a circuit with fractional gates)".into(),
            (false, false) => "none of the twirling (fractional gates and readouts in the middle cannot be twirled)".into(),
        });
    }
    if asked.dd {
        options.insert("dynamical_decoupling".into(), json!({"enable": true, "sequence_type": DD_SEQUENCE}));
        applied.push(format!("dynamical decoupling ({DD_SEQUENCE})"));
    }
    (Value::Object(options), applied)
}

// ───────────────────────────── Expectation values ─────────────────────────────

/// The noise model's values for `observables`: uncorrected, and with the
/// corrections asked for (see [`crate::estimator`]). Empty when the program is
/// too large to simulate here or there is no calibration.
fn model_values(bare: &Program, backend: &str, device: &Device, cal: &DeviceCal, observables: &[crate::estimator::Observable], asked: Mitigation, shots: u64, stop: &AtomicBool) -> (Vec<f64>, Vec<f64>, Vec<String>) {
    use crate::estimator::{extrapolate, fold, groups, mean_parity, measured_in, NOISE_FACTORS};
    if bare.n_qubits > work::WHOLE_QUBITS || hopeless(bare, shots) {
        return (Vec::new(), Vec::new(), Vec::new());
    }
    let (settings, which) = groups(observables, bare.n_qubits);
    let factors: &[usize] = if asked.zne { &NOISE_FACTORS } else { &NOISE_FACTORS[..1] };
    // For each setting: the physical qubit where each logical qubit is read, and the counts at each noise factor.
    let mut runs = Vec::new();
    for setting in &settings {
        let read = measured_in(bare, setting);
        let Ok(isa) = translate_for(&read, backend, device, Some(&cal.quality), false, &Watch::default()) else { return (Vec::new(), Vec::new(), Vec::new()) };
        let at: Vec<u32> = isa.final_positions.iter().map(|&row| isa.physical[row]).collect();
        let mut counts = Vec::new();
        for &f in factors {
            let folded = IsaCircuit { qasm: fold(&isa.qasm, f), ..isa.clone() };
            let c = calibrated_counts(&read, &folded, None, cal, shots, work::NOISY_SECONDS, stop).0;
            if c.is_empty() {
                return (Vec::new(), Vec::new(), Vec::new());
            }
            counts.push(c);
        }
        runs.push((at, counts));
    }
    // A Pauli's value at noise factor `k`, divided by its readout shrinkage if asked.
    let term = |p: &crate::estimator::Pauli, g: Option<usize>, k: usize, trex: bool| -> f64 {
        let Some(g) = g else { return 1.0 };
        let (at, counts) = &runs[g];
        let value = mean_parity(&counts[k], p).unwrap_or(0.0);
        if !trex {
            return value;
        }
        let shrink: f64 = p.iter().map(|(q, _)| {
            let phys = at[*q as usize] as usize;
            1.0 - cal.read1_given0.get(phys).copied().unwrap_or(0.0) - cal.read0_given1.get(phys).copied().unwrap_or(0.0)
        }).product();
        if shrink > 0.05 { value / shrink } else { value }
    };
    let value = |o: usize, k: usize, trex: bool| observables[o].terms.iter().zip(&which[o]).map(|((c, p), g)| c * term(p, *g, k, trex)).sum::<f64>();
    let plain: Vec<f64> = (0..observables.len()).map(|o| value(o, 0, false)).collect();
    if !asked.trex && !asked.zne {
        return (plain, Vec::new(), Vec::new());
    }
    let corrected = (0..observables.len()).map(|o| {
        if asked.zne {
            let points: Vec<(f64, f64)> = factors.iter().enumerate().map(|(k, f)| (*f as f64, value(o, k, asked.trex))).collect();
            extrapolate(&points).unwrap_or(points[0].1)
        } else {
            value(o, 0, true)
        }
    }).collect();
    let mut words = Vec::new();
    if asked.trex {
        words.push("readout correction from the calibration".to_string());
    }
    if asked.zne {
        words.push("zero-noise extrapolation (each cz ×1, ×3, ×5, straight line)".to_string());
    }
    (plain, corrected, words)
}

/// The Estimator options for what was asked, and in words what was applied.
fn estimator_options(asked: Mitigation, shots: u64, isa: &IsaCircuit) -> (Value, Vec<String>) {
    let mut options = serde_json::Map::new();
    let mut applied = Vec::new();
    options.insert("default_shots".into(), json!(shots));
    options.insert("resilience_level".into(), json!(0));
    let mut resilience = json!({"measure_mitigation": asked.trex, "zne_mitigation": asked.zne});
    if asked.zne {
        resilience["zne"] = json!({"noise_factors": [1, 3, 5], "extrapolator": "linear"});
    }
    options.insert("resilience".into(), resilience);
    // TREX learns the readout errors by twirling the readouts.
    // IBM does not twirl the gates of a circuit with fractional gates (`rzz`, `rx`).
    let gates = asked.twirling && isa.fractional_gates + isa.fractional_pulses == 0;
    options.insert("twirling".into(), json!({"enable_gates": gates, "enable_measure": asked.trex}));
    if asked.trex {
        applied.push("readout correction (TREX)".into());
    }
    if asked.zne {
        applied.push("zero-noise extrapolation (noise ×1, ×3, ×5, straight line)".into());
    }
    if gates {
        applied.push("twirling of gates".into());
    } else if asked.twirling {
        applied.push("no twirling of gates (the circuit has fractional gates)".into());
    }
    if asked.dd {
        options.insert("dynamical_decoupling".into(), json!({"enable": true, "sequence_type": DD_SEQUENCE}));
        applied.push(format!("dynamical decoupling ({DD_SEQUENCE})"));
    }
    (Value::Object(options), applied)
}

/// Like [`submit`], for the expectation values of `observables` (IBM's Estimator).
#[allow(clippy::too_many_arguments)]
fn submit_estimator(source: &str, params: &[(String, f64)], backend: &str, shots: u64, max_seconds: u64, mitigation: Mitigation, title: &str, local: bool, work: &Work, observables: &str, sweep: Option<&(String, Vec<f64>)>) -> Result<Value, String> {
    if practice(backend).is_some() && !local {
        return Err(format!("{backend} is a practice copy of a real device: it can only be simulated here. Connect an IBM account to run on the real one."));
    }
    let creds = if practice(backend).is_some() { None } else { Some(credentials()?) };
    if !(1..=100_000).contains(&shots) {
        return Err("Shots must be between 1 and 100,000.".into());
    }
    if !(1..=MAX_SECONDS).contains(&max_seconds) {
        return Err(format!("The time limit must be between 1 and {MAX_SECONDS} seconds."));
    }
    let runs = sweep_params(source, params, sweep)?;
    let (size, _) = work::measure(source, &runs[0].1)?;
    fits(&size, runs.len())?;
    let (device, cal) = device_for(backend)?;
    // Zero-noise extrapolation repeats the `cz`: it is done without fractional gates.
    let device = device.with_fractional(mitigation.fractional && !mitigation.zne);
    let quality = cal.as_deref().map(|c| &c.quality);
    let mut parsed = Vec::new();
    let mut corrections = Vec::new();
    let mut points = Vec::new();
    let mut circuits: Vec<(IsaCircuit, usize)> = Vec::new();
    for (value, at) in &runs {
        let program = compile_for_hardware(source, at)?;
        let bare = crate::estimator::without_measurements(&program)?;
        if parsed.is_empty() {
            parsed = crate::estimator::parse(observables, bare.n_qubits)?;
        } else if circuits.first().is_some_and(|(_, n)| *n != bare.n_qubits) {
            return Err("Every value of a sweep must give a program with the same number of qubits. Sweep an angle, as in `ry(theta) q[0];`, not a size.".into());
        }
        let turn = work.turn(&size)?;
        let isa = to_isa_watched(&bare, &device.target, quality, true, false, &work.watch)?;
        drop(turn);
        work.watch.begin(Stage::Simulating, 0, 0);
        let (model, model_corrected, words) = match cal.as_deref() {
            Some(cal) => model_values(&bare, backend, &device, cal, &parsed, mitigation, shots, &work.watch.stop),
            None => (Vec::new(), Vec::new(), Vec::new()),
        };
        corrections = words;
        work.check()?;
        let exact = crate::estimator::exact(&bare, &parsed);
        work.check()?;
        points.push(SweepPoint { value: *value, physical: isa.physical.clone(), two_qubit_gates: isa.two_qubit_gates, two_qubit_depth: isa.two_qubit_depth, fractional_gates: isa.fractional_gates, swaps: isa.swaps, exact, model_values: model, model_corrected, ..Default::default() });
        circuits.push((isa, bare.n_qubits));
    }
    work.commit()?;
    let (isa, n_qubits) = circuits[0].clone();
    let worst = circuits.iter().map(|(c, _)| c).max_by_key(|c| c.fractional_gates + c.fractional_pulses).unwrap_or(&isa);
    let (options, applied) = estimator_options(if local { Mitigation::default() } else { mitigation }, shots, worst);
    let id = if local {
        if points.iter().any(|p| p.model_values.is_empty()) {
            return Err("This program is too large to simulate here with the device's noise (more than 24 qubits). Try fewer qubits.".into());
        }
        local_id()
    } else {
        let n = device.target.n_qubits;
        let pubs: Vec<Value> = circuits.iter().map(|(c, _)| {
            let at: Vec<u32> = c.final_positions.iter().map(|&row| c.physical[row]).collect();
            let terms: Vec<Value> = parsed.iter().map(|o| Value::Object(crate::estimator::device_terms(o, &at, n))).collect();
            // A barrier on the last qubit: the circuit is as wide as the device, like the labels.
            json!([format!("{}barrier ${};\n", c.qasm, n.saturating_sub(1)), terms])
        }).collect();
        let body = json!({
            "program_id": "estimator",
            "backend": backend,
            "cost": max_seconds,
            "params": {"pubs": pubs, "options": options, "version": 2},
        });
        let creds = creds.as_ref().ok_or("Connect an IBM account first.")?;
        let answer = api(creds, "POST", "/v1/jobs", Some(&body))?;
        answer["id"].as_str().ok_or("IBM accepted the job but returned no identifier.")?.to_string()
    };
    let p0 = points[0].clone();
    let single = sweep.is_none();
    let record = JobRecord {
        id: id.clone(),
        model: BTreeMap::new(),
        model_rates: None,
        model_calibrated: !p0.model_values.is_empty(),
        approximate: None,
        local,
        backend: backend.to_string(),
        title: title.chars().take(80).collect(),
        created: iso_now(),
        shots,
        n_clbits: 0,
        cregs: Vec::new(),
        qubits: n_qubits,
        physical: isa.physical.clone(),
        two_qubit_gates: isa.two_qubit_gates,
        fractional_gates: isa.fractional_gates,
        two_qubit_depth: isa.two_qubit_depth,
        swaps: isa.swaps,
        ideal: BTreeMap::new(),
        status: if local { "Simulated".into() } else { "Queued".into() },
        counts: None,
        error: None,
        max_seconds,
        used_seconds: None,
        estimated_seconds: None,
        mitigation: applied,
        estimator: Some(EstimatorJob {
            observables: parsed.iter().map(|o| o.text.clone()).collect(),
            exact: if single { p0.exact } else { Vec::new() },
            model: if single { p0.model_values } else { Vec::new() },
            model_corrected: if single { p0.model_corrected } else { Vec::new() },
            corrections,
            device: None,
            device_std: None,
        }),
        sweep: sweep.map(|(name, _)| Sweep { name: name.clone(), points }),
        imported: false,
        readout: None,
    };
    store_new(&record, local)?;
    Ok(job_json(&record))
}

/// Numbers in an Estimator result: a number, a list, or a list of lists.
fn numbers(v: &Value) -> Option<Vec<f64>> {
    match v {
        Value::Number(n) => Some(vec![n.as_f64()?]),
        Value::Array(items) => items.iter().map(numbers).collect::<Option<Vec<_>>>().map(|v| v.concat()),
        Value::Object(o) => o.get("__value__").or_else(|| o.get("value")).and_then(numbers),
        _ => None,
    }
}

/// `evs` and `stds` of result `pub_index` of an Estimator job.
fn decode_values(results: &Value, pub_index: usize) -> Option<(Vec<f64>, Option<Vec<f64>>)> {
    let data = &results["results"][pub_index]["data"];
    Some((numbers(&data["evs"])?, numbers(&data["stds"])))
}

// ───────────────────────────── Jobs ─────────────────────────────

/// Cancelled here, and the provider has not said yet how it ended.
pub(crate) const CANCELLING: &str = "Cancelling";

/// The status to show: a job being cancelled stays so until it ends.
pub(crate) fn still_cancelling(before: &str, now: &str) -> String {
    if before == CANCELLING && !is_final(now) { before.into() } else { now.into() }
}

/// Asked to cancel: one that ended in the meantime keeps how it ended.
pub(crate) fn mark_cancelling(status: &mut String) {
    if !is_final(status) {
        *status = CANCELLING.into();
    }
}

pub(crate) fn is_final(status: &str) -> bool {
    matches!(status, "Completed" | "Failed" | "Simulated") || status.starts_with("Cancelled")
}

/// The job without the register where `reset` throws its outcomes away: it is
/// not the program's, and it would split each result in two.
fn without_reset(job: &JobRecord) -> std::borrow::Cow<'_, JobRecord> {
    let Some((_, start, size)) = job.cregs.iter().find(|r| r.0 == qr2_lang::qasm::RESET_BIT).cloned() else { return std::borrow::Cow::Borrowed(job) };
    let mut job = job.clone();
    let shorter = |cregs: &mut Vec<(String, u32, u32)>| {
        cregs.retain(|r| r.0 != qr2_lang::qasm::RESET_BIT);
        cregs.iter_mut().filter(|r| r.1 > start).for_each(|r| r.1 -= size);
    };
    // The text of an outcome has bit 0 on the right.
    let without = |counts: &mut BTreeMap<String, u64>| {
        let old = std::mem::take(counts);
        *counts = merge(old.into_iter().map(|(bits, n)| {
            let end = bits.len().saturating_sub(start as usize);
            let from = end.saturating_sub(size as usize);
            (format!("{}{}", &bits[..from], &bits[end..]), n)
        }));
    };
    shorter(&mut job.cregs);
    job.n_clbits = job.n_clbits.saturating_sub(size as usize);
    without(&mut job.ideal);
    without(&mut job.model);
    job.counts.as_mut().map(without);
    for p in job.sweep.iter_mut().flat_map(|s| &mut s.points) {
        without(&mut p.ideal);
        without(&mut p.model);
        p.counts.as_mut().map(without);
    }
    std::borrow::Cow::Owned(job)
}

/// A job as the IDE sees it: with the histogram rows already built, and for
/// a sweep, each value as a job of its own (`sweep.points`).
pub(crate) fn job_json(job: &JobRecord) -> Value {
    let clean = without_reset(job);
    let job: &JobRecord = &clean;
    let mut out = job_json_one(job);
    if let Some(sweep) = &job.sweep {
        let points: Vec<Value> = sweep.points.iter().map(|p| {
            let mut one = job.clone();
            one.sweep = None;
            (one.physical, one.two_qubit_gates, one.two_qubit_depth, one.fractional_gates, one.swaps) = (p.physical.clone(), p.two_qubit_gates, p.two_qubit_depth, p.fractional_gates, p.swaps);
            (one.ideal, one.model, one.counts) = (p.ideal.clone(), p.model.clone(), p.counts.clone());
            one.model_rates = p.model_rates.or(job.model_rates);
            if !p.cregs.is_empty() {
                one.cregs = p.cregs.clone();
            }
            if let Some(e) = one.estimator.as_mut() {
                if !p.observables.is_empty() {
                    e.observables = p.observables.clone();
                }
                (e.exact, e.model, e.model_corrected, e.device, e.device_std) = (p.exact.clone(), p.model_values.clone(), p.model_corrected.clone(), p.device.clone(), p.device_std.clone());
            }
            let mut v = job_json_one(&one);
            v["value"] = json!(p.value);
            v
        }).collect();
        let done = sweep.points.iter().all(|p| p.counts.is_some() || p.device.is_some());
        out["has_counts"] = json!(done && job.estimator.is_none());
        out["sweep"] = json!({"name": sweep.name, "points": points});
    }
    out["approximate"] = json!(job.approximate);
    out["too_spread"] = json!(job.ideal.len() as u64 * 3 > job.ideal.values().sum::<u64>().max(30));
    out
}

fn job_json_one(job: &JobRecord) -> Value {
    // Per outcome: (device, ideal, local model with noise).
    let mut rows: BTreeMap<&str, (u64, u64, u64)> = BTreeMap::new();
    for (bits, n) in job.counts.iter().flatten() {
        rows.entry(bits).or_default().0 = *n;
    }
    for (bits, n) in &job.ideal {
        rows.entry(bits).or_default().1 = *n;
    }
    for (bits, n) in &job.model {
        rows.entry(bits).or_default().2 = *n;
    }
    let mut list: Vec<(&str, (u64, u64, u64))> = rows.into_iter().collect();
    list.sort_by(|a, b| (b.1 .0 + b.1 .1 + b.1 .2).cmp(&(a.1 .0 + a.1 .1 + a.1 .2)).then(a.0.cmp(b.0)));
    let shown = list.len().min(32);
    let rows: Vec<Value> = list[..shown]
        .iter()
        .map(|(bits, (device, ideal, model))| {
            let value = u64::from_str_radix(bits, 2).unwrap_or(0);
            let cregs: Vec<Value> = job.cregs.iter().map(|(name, start, size)| json!({"name": name, "value": crate::session::exact((value >> start) & u64::MAX.checked_shr(64 - *size).unwrap_or(0))})).collect();
            json!({"bits": bits, "device": device, "ideal": ideal, "model": model, "cregs": cregs})
        })
        .collect();
    // Classical (Hellinger) fidelity between two distributions: 1 = identical.
    let agreement = |a: &BTreeMap<String, u64>, b: &BTreeMap<String, u64>| {
        let (total_a, total_b) = (a.values().sum::<u64>().max(1) as f64, b.values().sum::<u64>().max(1) as f64);
        let overlap: f64 = a.iter().map(|(bits, n)| (*n as f64 / total_a * *b.get(bits).unwrap_or(&0) as f64 / total_b).sqrt()).sum();
        overlap * overlap
    };
    // When almost every run of the ideal simulation gives a different outcome, two
    // samples of the very same distribution share next to none: there is nothing to compare.
    let spread = job.ideal.len() as u64 * 3 > job.ideal.values().sum::<u64>().max(30);
    let agreement = |a: &BTreeMap<String, u64>, b: &BTreeMap<String, u64>| (!spread).then(|| agreement(a, b));
    let fidelity = job.counts.as_ref().filter(|_| !job.ideal.is_empty()).and_then(|counts| agreement(counts, &job.ideal));
    let model_fidelity = (!job.model.is_empty() && !job.ideal.is_empty()).then(|| agreement(&job.model, &job.ideal)).flatten();
    let model_vs_device = job.counts.as_ref().filter(|_| !job.model.is_empty()).and_then(|counts| agreement(counts, &job.model));
    json!({
        "id": job.id, "backend": job.backend, "title": job.title, "created": job.created, "shots": job.shots,
        "status": job.status, "final": is_final(&job.status), "error": job.error,
        "qubits": job.qubits, "physical": job.physical, "two_qubit_gates": job.two_qubit_gates, "fractional_gates": job.fractional_gates,
        "two_qubit_depth": job.two_qubit_depth, "swaps": job.swaps,
        "has_ideal": !job.ideal.is_empty(), "has_counts": job.counts.is_some(),
        "rows": rows, "hidden_rows": list.len() - shown, "fidelity": fidelity,
        "local": job.local, "model_calibrated": job.model_calibrated, "has_model": !job.model.is_empty(), "model_fidelity": model_fidelity, "model_vs_device": model_vs_device,
        "model_rates": job.model_rates.map(|(two, read)| json!({"two_qubit": two, "readout": read})),
        "imported": job.imported, "max_seconds": (job.max_seconds > 0).then_some(job.max_seconds), "used_seconds": job.used_seconds, "estimated_seconds": job.estimated_seconds, "mitigation": job.mitigation,
        "estimator": job.estimator.as_ref().map(|e| {
            let at = |v: &Vec<f64>, k: usize| v.get(k).copied();
            json!({
                "corrections": e.corrections,
                "rows": e.observables.iter().enumerate().map(|(k, text)| json!({
                    "observable": text, "exact": at(&e.exact, k), "model": at(&e.model, k), "corrected": at(&e.model_corrected, k),
                    "device": e.device.as_ref().and_then(|v| at(v, k)), "std": e.device_std.as_ref().and_then(|v| at(v, k)),
                })).collect::<Vec<_>>(),
            })
        }),
    })
}

/// Every outcome of a job, with each register's value as the program's form
/// receives it after a local `shots` (`{"c": 3}`), and how many times the
/// device, the local model and the ideal simulation gave it. Unlike the rows
/// of [`job_json`], none is left out.
pub(crate) fn outcomes_json(job: &JobRecord) -> Value {
    let clean = without_reset(job);
    let job: &JobRecord = &clean;
    let mut all: BTreeMap<&str, [u64; 3]> = BTreeMap::new();
    for (k, series) in [job.counts.as_ref(), Some(&job.model), Some(&job.ideal)].into_iter().enumerate() {
        for (bits, n) in series.into_iter().flatten() {
            all.entry(bits).or_default()[k] = *n;
        }
    }
    let outcomes: Vec<Value> = all.iter().map(|(bits, [device, model, ideal])| {
        let value = u64::from_str_radix(bits, 2).unwrap_or(0);
        let cregs: serde_json::Map<String, Value> = job.cregs.iter().map(|(name, start, size)| (name.clone(), crate::session::exact((value >> start) & u64::MAX.checked_shr(64 - *size).unwrap_or(0)))).collect();
        json!({"bits": bits, "cregs": cregs, "device": device, "model": model, "ideal": ideal})
    }).collect();
    json!({"id": job.id, "backend": job.backend, "local": job.local, "shots": job.shots, "has_counts": job.counts.is_some(), "outcomes": outcomes})
}

/// [`outcomes_json`] of a job in the local list.
pub fn outcomes(id: &str) -> Result<Value, String> {
    let job = load_jobs().into_iter().find(|j| j.id == id).ok_or("That job is not in the local history.")?;
    Ok(outcomes_json(&job))
}

/// Local history, as it was the last time each job was queried.
pub fn jobs() -> Value {
    json!(load_jobs().iter().map(job_json).collect::<Vec<_>>())
}

/// Sampler samples of result `pub_index`: one hexadecimal string per shot (`"0x3"`).
fn decode_samples(results: &Value, n_clbits: usize, readout: Option<&Readout>, pub_index: usize) -> Option<BTreeMap<String, u64>> {
    let data = results["results"][pub_index]["data"].as_object()?;
    let samples = data.get("c").or_else(|| data.values().next())?["samples"].as_array()?;
    let mut counts = BTreeMap::new();
    for s in samples {
        let value = u64::from_str_radix(s.as_str()?.trim_start_matches("0x"), 16).ok()?;
        let value = readout.map_or(value, |r| r.program_bits(value));
        *counts.entry(bit_string(value, n_clbits)).or_insert(0) += 1;
    }
    Some(counts)
}

/// Queries the status of a job at IBM and, if it has finished, fetches the results.
pub fn refresh(id: &str) -> Result<Value, String> {
    let known = load_jobs().into_iter().find(|j| j.id == id).ok_or("That job is not in the local history.")?;
    let done = match &known.sweep {
        Some(sw) => sw.points.iter().all(|p| p.counts.is_some() || p.device.is_some()),
        None => known.counts.is_some() || known.estimator.as_ref().is_some_and(|e| e.device.is_some()),
    };
    if known.local || (is_final(&known.status) && (done || known.status != "Completed")) {
        return Ok(job_json(&known));
    }
    let creds = credentials()?;
    let remote = api(&creds, "GET", &format!("/v1/jobs/{id}?exclude_params=true"), None)?;
    let status = remote["state"]["status"].as_str().or(remote["status"].as_str()).unwrap_or("Queued").to_string();
    let reason_code = remote["state"]["reason_code"].as_i64();
    let reason = remote["state"]["reason"].as_str().map(|text| explain(reason_code, 0, text));
    let estimate = remote["estimated_running_time_seconds"].as_f64();
    // What was billed is in the job's metrics, once the device is done with it.
    let used = if is_final(&status) { api(&creds, "GET", &format!("/v1/jobs/{id}/metrics"), None).ok().and_then(|m| used_seconds(&m)) } else { None };
    let (mut counts, mut values) = (Vec::new(), Vec::new());
    let mut found_registers = Vec::new();
    if status == "Completed" {
        let results = api(&creds, "GET", &format!("/v1/jobs/{id}/results"), None)?;
        let unknown = || "IBM returned results in a format this version does not understand.".to_string();
        // One result per circuit: one, or one per value of a sweep.
        for k in 0..known.sweep.as_ref().map_or(1, |s| s.points.len()) {
            if known.estimator.is_some() {
                values.push(decode_values(&results, k).ok_or_else(unknown)?);
            } else if known.imported {
                let own = known.sweep.as_ref().map(|s| &s.points[k].cregs).filter(|c| !c.is_empty()).unwrap_or(&known.cregs);
                let registers = result_registers(&results, k, own);
                counts.push(decode_registers(&results, k, &registers).ok_or_else(unknown)?);
                found_registers.push(registers);
            } else {
                counts.push(decode_samples(&results, known.n_clbits, known.readout.as_ref(), k).ok_or_else(unknown)?);
            }
        }
    }
    let updated = update_job(id, |job| {
        job.status = still_cancelling(&job.status, &status);
        job.error = if status == "Failed" {
            reason.clone().or(Some("The device reported a failure.".into()))
        } else if status.contains("Ran too long") {
            Some(format!("IBM stopped it at the time limit{}. Send it again with a higher limit, or with fewer shots.", if job.max_seconds > 0 { format!(" of {} s", job.max_seconds) } else { String::new() }))
        } else {
            None
        };
        if used.is_some() {
            job.used_seconds = used;
        }
        if let Some(first) = found_registers.first() {
            job.n_clbits = first.iter().map(|r| r.2 as usize).sum();
            job.cregs = first.clone();
            for (point, registers) in job.sweep.iter_mut().flat_map(|s| &mut s.points).zip(&found_registers) {
                point.cregs = registers.clone();
            }
            if job.estimator.is_none() {
                job.shots = counts.first().map_or(job.shots, |c| c.values().sum());
            }
        }
        if estimate.is_some() {
            job.estimated_seconds = estimate;
        }
        if let Some(sweep) = job.sweep.as_mut() {
            for (point, c) in sweep.points.iter_mut().zip(&counts) {
                point.counts = Some(c.clone());
            }
            for (point, (evs, stds)) in sweep.points.iter_mut().zip(&values) {
                point.device = Some(evs.clone());
                point.device_std = stds.clone();
            }
        } else {
            if let Some(c) = counts.first() {
                job.counts = Some(c.clone());
            }
            if let (Some((evs, stds)), Some(est)) = (values.first().cloned(), job.estimator.as_mut()) {
                est.device = Some(evs);
                est.device_std = stds;
            }
        }
    });
    updated.map(|j| job_json(&j)).ok_or_else(|| "That job is not in the local history.".into())
}

/// Device time billed for a job, from `GET /v1/jobs/{id}/metrics`
/// (`usage.qpu_charge_time_seconds`, or the older names of that figure).
fn used_seconds(metrics: &Value) -> Option<f64> {
    let usage = &metrics["usage"];
    ["qpu_charge_time_seconds", "quantum_seconds", "seconds"].iter().find_map(|k| usage[*k].as_f64())
}

pub fn cancel(id: &str) -> Result<Value, String> {
    if id.starts_with("local-") {
        return Err("A local simulation has nothing to cancel.".into());
    }
    if !load_jobs().iter().any(|j| j.id == id) {
        return Err("That job is not in the local history.".into());
    }
    let creds = credentials()?;
    api(&creds, "POST", &format!("/v1/jobs/{id}/cancel"), None)?;
    // IBM may still finish it: the next queries say how it ended.
    update_job(id, |job| mark_cancelling(&mut job.status)).map(|j| job_json(&j)).ok_or_else(|| "That job is not in the local history.".into())
}

// ─────────────────────── Jobs made elsewhere ───────────────────────

/// One page of the jobs of the instance at IBM, newest first, with those
/// already in the local list marked.
pub fn remote_jobs(offset: u64) -> Result<Value, String> {
    let creds = credentials()?;
    let page = api(&creds, "GET", &format!("/v1/jobs?limit={REMOTE_PAGE}&offset={offset}&exclude_params=true"), None)?;
    let known: std::collections::HashSet<String> = load_jobs().into_iter().map(|j| j.id).collect();
    let jobs: Vec<Value> = page["jobs"].as_array().map(Vec::as_slice).unwrap_or_default().iter().map(|j| {
        let id = j["id"].as_str().unwrap_or_default();
        let status = j["state"]["status"].as_str().or(j["status"].as_str()).unwrap_or("Queued");
        json!({
            "id": id, "backend": j["backend"], "created": j["created"], "program": j["program"]["id"], "status": status,
            "used_seconds": used_seconds(j), "reason": j["state"]["reason"].as_str().map(|r| explain(j["state"]["reason_code"].as_i64(), 0, r)),
            "known": known.contains(id), "importable": matches!(j["program"]["id"].as_str(), Some("sampler" | "estimator")),
        })
    }).collect();
    Ok(json!({"jobs": jobs, "count": page["count"], "offset": offset, "limit": REMOTE_PAGE}))
}

/// Jobs listed per page of [`remote_jobs`].
const REMOTE_PAGE: u64 = 20;

/// Brings a job made outside oxid-qr2 into the local list: its status and,
/// once finished, its results. Circuits in OpenQASM are also simulated here,
/// to give the ideal result (or the exact values) next to the device's.
pub fn import(id: &str) -> Result<Value, String> {
    if load_jobs().iter().any(|j| j.id == id) {
        return Err("That job is already in the list.".into());
    }
    let creds = credentials()?;
    let detail = api(&creds, "GET", &format!("/v1/jobs/{id}"), None)?;
    let status = detail["state"]["status"].as_str().or(detail["status"].as_str()).unwrap_or("Queued");
    let results = if status == "Completed" { Some(api(&creds, "GET", &format!("/v1/jobs/{id}/results"), None)?) } else { None };
    let used = if is_final(status) { api(&creds, "GET", &format!("/v1/jobs/{id}/metrics"), None).ok().and_then(|m| used_seconds(&m)) } else { None };
    let record = imported_record(&detail, results.as_ref(), used, &AtomicBool::new(false))?;
    store_new(&record, false)?;
    Ok(job_json(&record))
}

/// `$143`, `$142`… renumbered `$0`, `$1`… in order of appearance, so that
/// a circuit for a 156-qubit device can be simulated here; and which
/// device qubit each new number stands for.
fn compact_physical(qasm: &str) -> (String, Vec<u32>) {
    let (mut out, mut physical) = (String::with_capacity(qasm.len()), Vec::<u32>::new());
    let mut chars = qasm.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let digits: String = if c == '$' { qasm[i + 1..].chars().take_while(char::is_ascii_digit).collect() } else { String::new() };
        match digits.parse::<u32>() {
            Ok(q) => {
                let k = physical.iter().position(|&p| p == q).unwrap_or_else(|| { physical.push(q); physical.len() - 1 });
                out.push_str(&format!("${k}"));
                for _ in 0..digits.len() { chars.next(); }
            }
            Err(_) => out.push(c),
        }
    }
    (out, physical)
}

/// Observables of an Estimator pub as IBM keeps them: a label, `{label: coefficient}`,
/// or a list of those. Each becomes (text with device qubits, terms).
fn pub_observables(v: &Value) -> Option<Vec<Vec<(f64, String)>>> {
    let one = |v: &Value| -> Option<Vec<(f64, String)>> {
        match v {
            Value::String(label) => Some(vec![(1.0, label.clone())]),
            Value::Object(map) => map.iter().map(|(label, c)| Some((c.as_f64().or_else(|| c.get(0).and_then(Value::as_f64))?, label.clone()))).collect(),
            _ => None,
        }
    };
    match v {
        Value::Array(items) => items.iter().map(one).collect(),
        other => one(other).map(|o| vec![o]),
    }
}

/// A Pauli label (qubit 0 on the right) written with its qubits, as `0.5 Z142 Z143`.
/// `rename` maps a qubit to the number it is written with (`None`: not in the circuit).
fn pauli_text(terms: &[(f64, String)], rename: impl Fn(u32) -> Option<u32>) -> Option<String> {
    let mut out = String::new();
    for (k, (c, label)) in terms.iter().enumerate() {
        let letters: Vec<String> = label.chars().rev().enumerate().filter(|(_, l)| *l != 'I').map(|(q, l)| rename(q as u32).map(|q| format!("{l}{q}"))).collect::<Option<_>>()?;
        let sign = if *c < 0.0 { "- " } else if k > 0 { "+ " } else { "" };
        let size = if (c.abs() - 1.0).abs() < 1e-12 && !letters.is_empty() { String::new() } else { format!("{} ", c.abs()) };
        out.push_str(&format!("{sign}{size}{} ", letters.join(" ")));
    }
    Some(out.trim().to_string())
}

/// The qubits an observable looks at.
fn observed(terms: &Vec<(f64, String)>) -> Vec<u32> {
    terms.iter().flat_map(|(_, label)| label.chars().rev().enumerate().filter(|(_, l)| *l != 'I').map(|(q, _)| q as u32)).collect()
}

/// Classical registers of a Sampler result, as (name, first bit, size): in the
/// order the circuit declares them when known, else as IBM lists them.
fn result_registers(results: &Value, pub_index: usize, declared: &[(String, u32, u32)]) -> Vec<(String, u32, u32)> {
    let Some(data) = results["results"][pub_index]["data"].as_object() else { return Vec::new() };
    if !declared.is_empty() && declared.iter().all(|(name, ..)| data.contains_key(name)) {
        return declared.to_vec();
    }
    let mut start = 0;
    data.iter().filter_map(|(name, reg)| {
        let size = reg["num_bits"].as_u64()? as u32;
        let r = (name.clone(), start, size);
        start += size;
        Some(r)
    }).collect()
}

/// Counts of a Sampler result with one or more registers, each placed at its first bit.
fn decode_registers(results: &Value, pub_index: usize, registers: &[(String, u32, u32)]) -> Option<BTreeMap<String, u64>> {
    let data = results["results"][pub_index]["data"].as_object()?;
    let n: u32 = registers.iter().map(|r| r.2).sum();
    if n > 64 || registers.is_empty() {
        return None;
    }
    let columns: Vec<(&Vec<Value>, u32)> = registers.iter().map(|(name, start, _)| Some((data.get(name)?["samples"].as_array()?, *start))).collect::<Option<_>>()?;
    let mut counts = BTreeMap::new();
    for shot in 0..columns[0].0.len() {
        let mut value = 0u64;
        for (samples, start) in &columns {
            value |= u64::from_str_radix(samples.get(shot)?.as_str()?.trim_start_matches("0x"), 16).ok()? << start;
        }
        *counts.entry(bit_string(value, n as usize)).or_insert(0) += 1;
    }
    Some(counts)
}

/// What the local list keeps of a job made elsewhere, from IBM's detail of it
/// (with its pubs) and, once it has finished, its results.
fn imported_record(detail: &Value, results: Option<&Value>, used: Option<f64>, stop: &AtomicBool) -> Result<JobRecord, String> {
    let program = detail["program"]["id"].as_str().unwrap_or_default();
    if !matches!(program, "sampler" | "estimator") {
        return Err(format!("Only Sampler and Estimator jobs can be brought in; this one ran `{program}`."));
    }
    let pubs = detail["params"]["pubs"].as_array().filter(|p| !p.is_empty()).ok_or("IBM gave no circuits for this job.")?;
    if pubs.len() > MAX_SWEEP * 4 {
        return Err(format!("This job has {} circuits; at most {} can be brought in.", pubs.len(), MAX_SWEEP * 4));
    }
    let estimator = program == "estimator";
    let options = &detail["params"]["options"];
    let default_shots = options["default_shots"].as_u64().or(detail["params"]["shots"].as_u64());
    let status = detail["state"]["status"].as_str().or(detail["status"].as_str()).unwrap_or("Queued").to_string();
    let mut points = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    let (mut shots, mut qubits, mut readable) = (0, 0, 0);
    let mut cregs = Vec::new();
    for (k, pub_) in pubs.iter().enumerate() {
        // A circuit as text is OpenQASM; Qiskit sends QPY, which this version cannot read.
        let qasm = pub_[0].as_str();
        let compact = qasm.map(compact_physical);
        let parsed = compact.as_ref().and_then(|(text, _)| {
            let options = CompileOptions { max_qubits: 24, ..CompileOptions::exact() };
            compile_with(text, &options, CompileEnv { params: &[], assets: Some(&no_panel) }).ok()
        });
        let physical = compact.as_ref().map(|c| c.1.clone()).unwrap_or_default();
        let two_qubit_gates = qasm.map_or(0, |q| q.split(';').filter(|l| ["cz ", "ecr ", "cx ", "rzz("].iter().any(|g| l.trim_start().starts_with(g))).count());
        let mut point = SweepPoint { value: (k + 1) as f64, physical: physical.clone(), two_qubit_gates, ..Default::default() };
        if parsed.is_some() {
            readable += 1;
        }
        if estimator {
            let obs = pub_observables(&pub_[1]).ok_or("The observables of this job are in a form this version does not read.")?;
            // A qubit without gates stays in |0>: it goes after the ones the circuit uses.
            let mut idle: Vec<u32> = if physical.is_empty() { Vec::new() } else { obs.iter().flat_map(observed).filter(|q| !physical.contains(q)).collect() };
            idle.sort_unstable();
            idle.dedup();
            let rename = |q: u32| if physical.is_empty() { Some(q) } else { physical.iter().chain(&idle).position(|&p| p == q).map(|i| i as u32) };
            point.observables = obs.iter().map(|o| pauli_text(o, Some).unwrap_or_default()).collect();
            if texts.is_empty() {
                texts = point.observables.clone();
            }
            if let (Some(program), Some(local)) = (parsed.as_ref(), obs.iter().map(|o| pauli_text(o, rename)).collect::<Option<Vec<_>>>()) {
                let bare = crate::estimator::without_measurements(program).ok().map(|b| Program { n_qubits: b.n_qubits + idle.len(), ..b });
                let parsed_obs = bare.as_ref().and_then(|b| local.iter().map(|t| crate::estimator::parse(t, b.n_qubits).ok().and_then(|mut v| v.pop())).collect::<Option<Vec<_>>>());
                if let (Some(b), Some(o)) = (bare, parsed_obs) {
                    if b.n_qubits <= 20 {
                        point.exact = crate::estimator::exact(&b, &o);
                    }
                }
            }
            if let Some((evs, stds)) = results.and_then(|r| decode_values(r, k)) {
                point.device = Some(evs);
                point.device_std = stds;
            }
        } else {
            let pub_shots = pub_.get(2).and_then(Value::as_u64).or(default_shots);
            let declared: Vec<(String, u32, u32)> = parsed.as_ref().map(|p| p.cregs.iter().map(|r| (r.name.clone(), r.start, r.size)).collect()).unwrap_or_default();
            let registers = results.map(|r| result_registers(r, k, &declared)).unwrap_or(declared);
            if let Some(counts) = results.and_then(|r| decode_registers(r, k, &registers)) {
                shots = shots.max(counts.values().sum());
                point.counts = Some(counts);
            }
            let s = pub_shots.unwrap_or(shots).max(1);
            shots = shots.max(s);
            if let (Some((text, _)), Some(_)) = (compact.as_ref(), parsed.as_ref()) {
                point.ideal = ideal_counts(text, &[], s, stop);
            }
            if k == 0 {
                cregs = registers.clone();
            }
            point.cregs = registers;
        }
        qubits = qubits.max(parsed.as_ref().map_or(physical.len(), |p| p.n_qubits));
        points.push(point);
    }
    let n_clbits = cregs.iter().map(|r| r.2 as usize).sum();
    let p0 = points[0].clone();
    let single = points.len() == 1;
    let mut mitigation = Vec::new();
    if readable < pubs.len() {
        mitigation.push(format!("{} of {} circuits are not in OpenQASM (Qiskit sends QPY): no ideal result for them", pubs.len() - readable, pubs.len()));
    }
    Ok(JobRecord {
        id: detail["id"].as_str().ok_or("IBM gave no identifier for this job.")?.to_string(),
        backend: detail["backend"].as_str().unwrap_or_default().to_string(),
        title: format!("{} job made elsewhere", if estimator { "Estimator" } else { "Sampler" }),
        // Without fractions of a second, and still in UTC.
        created: detail["created"].as_str().filter(|c| c.len() >= 19 && c.is_ascii()).map(|c| format!("{}Z", &c[..19])).unwrap_or_default(),
        shots: if estimator { options["default_shots"].as_u64().unwrap_or(0) } else { shots },
        n_clbits,
        cregs,
        qubits,
        physical: p0.physical.clone(),
        two_qubit_gates: p0.two_qubit_gates,
        status,
        ideal: if single { p0.ideal.clone() } else { BTreeMap::new() },
        counts: if single && !estimator { p0.counts.clone() } else { None },
        error: detail["state"]["reason"].as_str().map(|r| explain(detail["state"]["reason_code"].as_i64(), 0, r)),
        max_seconds: detail["cost"].as_u64().unwrap_or(0),
        used_seconds: used,
        estimated_seconds: detail["estimated_running_time_seconds"].as_f64(),
        mitigation,
        estimator: estimator.then(|| EstimatorJob {
            observables: texts,
            exact: if single { p0.exact.clone() } else { Vec::new() },
            device: if single { p0.device.clone() } else { None },
            device_std: if single { p0.device_std.clone() } else { None },
            ..Default::default()
        }),
        sweep: (!single).then(|| Sweep { name: "circuit".into(), points }),
        imported: true,
        ..Default::default()
    })
}

/// Removes a job from the local history (does not delete it from IBM).
pub fn forget(id: &str) -> Value {
    let _guard = locked(&STORE);
    let mut jobs = load_jobs();
    jobs.retain(|j| j.id != id);
    let _ = save_jobs(&jobs);
    json!(jobs.iter().map(job_json).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    /// How many qubits fit is the device's to say, not a number of ours.
    #[test]
    fn the_size_limit_is_the_device() {
        let ghz = |n: usize| format!("qreg q[{n}]; creg c[2]; h q[0]; for i in 0..{0} {{ cnot q[i], q[i+1]; }} measure q[0] -> c[0]; measure q[{0}] -> c[1];", n - 1);
        let on = |source: &str| super::prepare(source, &[], "fake_kingston", false, true);
        assert_eq!(on(&ghz(100)).unwrap()["two_qubit_gates"], 99);
        assert!(on(&ghz(140)).unwrap()["swaps"].as_u64().unwrap() > 0, "longer than any row of the chip");
        assert!(on(&ghz(156)).unwrap_err().contains("the part of this device that works has 151"));
        assert!(on(&ghz(157)).unwrap_err().contains("needs 157 qubits and this device has 156"));
        // Measuring them all by default does not fit the 64 bits of a result: said here, not after pressing Run.
        assert!(on("qreg q[65]; h q;").unwrap_err().contains("64 classical bits"));
    }

    use super::*;
    use qr2_lang::isa::to_isa_with;

    /// Stop ends the simulation at once.
    #[test]
    fn local_work_can_be_stopped() {
        let source = "qreg q[12]; creg c[12]; for r in 0..40 { h q; for i in 0..11 { cnot q[i], q[i + 1]; } measure q[0] -> c[0]; } measure q -> c;";
        let work = Work::default();
        let start = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                assert!(work.halt());
            });
            assert!(ideal_counts(source, &[], 9000, &work.watch.stop).is_empty());
        });
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        assert!(work.commit().is_err());
    }

    #[test]
    fn a_register_of_64_bits_is_shown_whole() {
        let bits = "1".repeat(64);
        let job = JobRecord {
            id: "x".into(), backend: "b".into(), title: "t".into(), created: iso_now(), shots: 1, n_clbits: 64,
            cregs: vec![("c".into(), 0, 64)], qubits: 1, physical: vec![0],
            two_qubit_gates: 0, fractional_gates: 0, two_qubit_depth: 0, swaps: 0, model: BTreeMap::new(), model_rates: None, local: false, model_calibrated: false, approximate: None,
            ideal: BTreeMap::new(), status: "Completed".into(), counts: Some([(bits, 1)].into_iter().collect()), error: None, max_seconds: 60, used_seconds: None, estimated_seconds: None, mitigation: vec![], estimator: None,
            sweep: None,
            imported: false,
            readout: None,
        };
        // As text: JavaScript would round it.
        assert_eq!(job_json(&job)["rows"][0]["cregs"][0]["value"], json!(u64::MAX.to_string()));
    }

    #[test]
    fn samples_are_counted_and_split_into_registers() {
        let results = json!({"results": [{"data": {"c": {"samples": ["0x3", "0x0", "0x3", "0x5"], "num_bits": 3}}}]});
        let counts = decode_samples(&results, 3, None, 0).unwrap();
        assert_eq!(counts.get("011"), Some(&2));
        assert_eq!(counts.get("101"), Some(&1));
        let job = JobRecord {
            id: "x".into(), backend: "b".into(), title: "t".into(), created: iso_now(), shots: 4, n_clbits: 3,
            cregs: vec![("a".into(), 0, 2), ("b".into(), 2, 1)], qubits: 3, physical: vec![0, 1, 2],
            two_qubit_gates: 1, fractional_gates: 0, two_qubit_depth: 1, swaps: 0, model: BTreeMap::new(), model_rates: None, local: false, model_calibrated: false, approximate: None,
            ideal: [("011".to_string(), 2u64), ("000".to_string(), 2u64)].into_iter().collect(),
            status: "Completed".into(), counts: Some(counts), error: None, max_seconds: 0, used_seconds: Some(2.0), estimated_seconds: None, mitigation: vec![], estimator: None,
            sweep: None,
            imported: false,
            readout: None,
        };
        let view = job_json(&job);
        let row = view["rows"].as_array().unwrap().iter().find(|r| r["bits"] == "101").unwrap();
        assert_eq!((row["cregs"][0]["value"].clone(), row["cregs"][1]["value"].clone()), (json!(1), json!(1)));
        // Partial overlap: √(0.5·0.5) + √(0.25·0.5), squared.
        let expected = (0.5f64 + (0.125f64).sqrt()).powi(2);
        assert!((view["fidelity"].as_f64().unwrap() - expected).abs() < 1e-9);
    }

    /// The limit travels where Qiskit puts `max_execution_time`, and the time
    /// billed is read from either place the API has used for it.
    /// Lesson 11 has a form in another file, which the dialog does not send.
    #[test]
    fn a_program_with_a_form_can_go_to_the_device() {
        let source = "qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c; ui vault = html \"11_rsa_vault.html\";";
        assert!(compile_for_hardware(source, &[]).is_ok());
        assert!(!ideal_counts(source, &[], 10, &AtomicBool::new(false)).is_empty());
    }

    #[test]
    fn every_job_carries_a_time_limit() {
        let body = job_body("ibm_x", vec![json!(["OPENQASM 3.0;", Value::Null, 100])], 60, json!({}));
        assert_eq!(body["cost"], json!(60));
        assert_eq!(body["params"]["pubs"][0][2], json!(100));
        // As ibm_kingston answered on 2026-12-22 (trimmed).
        let metrics = json!({"usage": {"qpu_charge_time_seconds": 3, "value": 0.035466, "unit": "resource_units", "status": "complete"}, "circuits_execution_time_ns": 25867776});
        assert_eq!(used_seconds(&metrics), Some(3.0));
        assert_eq!(used_seconds(&json!({"usage": {"quantum_seconds": 5.5}})), Some(5.5));
        assert_eq!(used_seconds(&json!({"timestamps": {}})), None);
    }

    /// What is asked for reaches IBM under the names of its Sampler options,
    /// and readouts in the middle of a circuit are left untwirled.
    #[test]
    fn error_mitigation_follows_the_circuit() {
        let isa = |source: &str| {
            let program = compile_for_hardware(source, &[]).unwrap();
            to_isa_with(&program, &Target::line(4), None, true, true).unwrap()
        };
        let bell = isa("qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;");
        assert!(!bell.mid_measurements);
        let both = Mitigation { twirling: true, dd: true, ..Default::default() };
        let (options, applied) = sampler_options(both, &bell);
        assert_eq!(options["twirling"], json!({"enable_gates": true, "enable_measure": true}));
        assert_eq!(options["dynamical_decoupling"]["sequence_type"], json!("XpXm"));
        assert_eq!(applied.len(), 2);
        assert_eq!(sampler_options(Mitigation::default(), &bell), (json!({}), vec![]));
        // Measured, then used again: the readout in the middle is not twirled.
        let again = isa("qreg q[2]; creg c[3]; h q[0]; measure q[0] -> c[0]; cnot q[0], q[1]; measure q[0] -> c[1]; measure q[1] -> c[2];");
        assert!(again.mid_measurements);
        assert_eq!(sampler_options(both, &again).0["twirling"]["enable_measure"], json!(false));
        assert!(isa("qreg q[1]; creg c[2]; h q[0]; measure_reset q[0] -> c[0]; measure q[0] -> c[1];").mid_measurements);
    }

    /// A circuit that decides while it runs takes no mitigation, and says why.
    #[test]
    fn decisions_take_no_mitigation() {
        let program = compile_for_hardware("qreg q[2]; creg c[2]; h q[0]; measure q[0] -> c[0]; if (c[0] == 1) { x q[1]; } measure q[1] -> c[1];", &[]).unwrap();
        let device = Device { target: Arc::new(Target::line(4)), dynamic: true, fractional: false };
        let isa = translate_for(&program, "ibm_x", &device, None, true, &Watch::default()).unwrap();
        assert_eq!(isa.conditionals, 1);
        let (options, applied) = sampler_options(Mitigation { twirling: true, dd: true, ..Default::default() }, &isa);
        assert_eq!(options, json!({}));
        assert!(applied[0].starts_with("none"), "{applied:?}");
        let old = Device { target: Arc::new(Target::line(4)), dynamic: false, fractional: false };
        assert!(translate_for(&program, "ibm_old", &old, None, true, &Watch::default()).unwrap_err().contains("does not run circuits that decide"));
        assert!(runs_decisions(&json!({"conditional": false, "supported_instructions": ["cz", "if_else"]})));
        assert!(runs_decisions(&json!({"supported_features": ["qasm3", "dynamic_circuits"]})));
        assert!(!runs_decisions(&json!({"conditional": true, "supported_instructions": ["cz"]})));
    }

    /// Each `reset` read back adds a hidden register before `c`: the model
    /// must still count the program's own bits.
    #[test]
    fn the_local_model_counts_the_programs_bits() {
        let source = "qreg q[2]; creg c[2]; x q[0]; measure_reset q[0] -> c[0]; x q[1]; measure q[1] -> c[1];";
        let program = compile_for_hardware(source, &[]).unwrap();
        let device = Device { target: Arc::new(Target::line(2)), dynamic: true, fractional: false };
        let isa = translate_for(&program, "ibm_x", &device, None, false, &Watch::default()).unwrap();
        assert!(isa.qasm.contains("reset"), "{}", isa.qasm);
        let counts = model_counts(&program, &isa.qasm, None, (0.0, 0.0), 50, &AtomicBool::new(false));
        assert_eq!(counts, [("11".to_string(), 50u64)].into_iter().collect());
    }

    /// The practice copies load, translate a program with their own
    /// calibration and noise, and are never sent to IBM.
    #[test]
    fn practice_devices_work_without_an_account() {
        assert_eq!(PRACTICE.len(), SNAPSHOTS.len(), "every snapshot must load");
        for p in PRACTICE.iter() {
            assert!(p.name.starts_with("fake_") && p.device.target.n_qubits > 100 && p.device.dynamic, "{}", p.name);
            assert_eq!(p.cal.t1.len(), p.device.target.n_qubits);
            assert!(p.cal.quality.cz_error.len() >= p.device.target.edges.len() / 2);
        }
        let source = "qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;";
        let prep = prepare(source, &[], "fake_kingston", false, false).unwrap();
        assert_eq!(prepare(source, &[], "fake_kingston", true, false).unwrap()["measurements"], 0);
        assert_eq!(prep["two_qubit_gates"], 1);
        assert!(prep["quality"]["calibrated"].as_str().is_some_and(|t| t.starts_with("20")), "{prep}");
        // The local model uses the copy's calibration: a Bell pair, a little noisy.
        let program = compile_for_hardware(source, &[]).unwrap();
        let (device, cal) = device_for("fake_kingston").unwrap();
        let isa = translate_for(&program, "fake_kingston", &device, cal.as_deref().map(|c| &c.quality), false, &Watch::default()).unwrap();
        let counts = calibrated_counts(&program, &isa, None, cal.as_deref().unwrap(), 4000, work::NOISY_SECONDS, &AtomicBool::new(false)).0;
        let agree = counts.get("00").unwrap_or(&0) + counts.get("11").unwrap_or(&0);
        assert!((3700..4000).contains(&agree), "{counts:?}");
        let refused = submit_with_ticket(source, &[], "fake_kingston", 100, 30, Mitigation::default(), "t", false, "practice-test", "", None, 0).unwrap_err();
        assert!(refused.contains("practice copy"), "{refused}");
    }

    /// Expectation values on a practice device: the noise lowers them, and
    /// the corrections bring them back toward the exact value. What IBM gets
    /// is a circuit as wide as the device and labels of that width.
    #[test]
    fn expectation_values_with_their_corrections() {
        let source = "qreg q[4]; creg c[4]; h q[0]; cnot q[0], q[1]; cnot q[1], q[2]; cnot q[2], q[3]; cnot q[2], q[3]; cnot q[2], q[3]; measure q -> c;";
        let program = compile_for_hardware(source, &[]).unwrap();
        let bare = crate::estimator::without_measurements(&program).unwrap();
        let observables = crate::estimator::parse("ZZII\nXXXX\n0.5 Z0 Z3 + 0.5", 4).unwrap();
        let exact = crate::estimator::exact(&bare, &observables);
        assert!(exact.iter().zip([1.0, 1.0, 1.0]).all(|(a, b)| (a - b).abs() < 1e-6), "{exact:?}");
        let (device, cal) = device_for("fake_kingston").unwrap();
        let cal = cal.unwrap();
        let asked = Mitigation { trex: true, zne: true, ..Default::default() };
        let (plain, corrected, words) = model_values(&bare, "fake_kingston", &device, &cal, &observables, asked, 6000, &AtomicBool::new(false));
        assert_eq!((plain.len(), corrected.len(), words.len()), (3, 3, 2));
        for k in 0..3 {
            assert!(plain[k] < 0.995 && plain[k] > 0.6, "{plain:?}");
            assert!((corrected[k] - 1.0).abs() < (plain[k] - 1.0).abs() + 0.02, "{k}: {plain:?} → {corrected:?}");
        }
        let isa = to_isa_with(&bare, &device.target, None, true, false).unwrap();
        let (options, applied) = estimator_options(asked, 500, &isa);
        assert_eq!((options["resilience"]["measure_mitigation"].clone(), options["twirling"]["enable_measure"].clone(), options["default_shots"].clone()), (json!(true), json!(true), json!(500)));
        assert_eq!(applied.len(), 2);
        let refused = submit_with_ticket(source, &[], "fake_kingston", 100, 30, Mitigation::default(), "t", false, "estimator-test", "ZZII", None, 0).unwrap_err();
        assert!(refused.contains("practice copy"), "{refused}");
        let wrong = submit_with_ticket(source, &[], "fake_kingston", 100, 30, Mitigation::default(), "t", true, "estimator-test", "ZZ", None, 0).unwrap_err();
        assert!(wrong.contains("4 qubits"), "{wrong}");
        let results = json!({"results": [{"data": {"evs": [0.9, -0.1], "stds": [0.01, 0.02]}}]});
        assert_eq!(decode_values(&results, 0), Some((vec![0.9, -0.1], Some(vec![0.01, 0.02]))));
        assert_eq!(decode_values(&json!({"results": [{"data": {"evs": {"__type__": "ndarray", "__value__": [[0.5]]}}}]}), 0), Some((vec![0.5], None)));
    }

    /// On a device that offers them, `rzz` and `rx` replace pairs of `cz` and
    /// of `sx`; the model counts each `rzz` once with its own calibrated error,
    /// gates with `rzz` are not twirled, and a circuit that decides while it runs keeps `cz`.
    #[test]
    fn fractional_gates_on_a_practice_device() {
        let qaoa = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[4] q;\nbit[4] c;\nh q;\nrzz(0.8) q[0], q[1];\nrzz(0.8) q[1], q[2];\nrzz(0.8) q[2], q[3];\nrx(0.6) q;\nc = measure q;\n";
        let plain = prepare(qaoa, &[], "fake_kingston", false, false).unwrap();
        let frac = prepare(qaoa, &[], "fake_kingston", false, true).unwrap();
        assert_eq!(frac["fractional_offered"], true);
        assert_eq!((plain["two_qubit_gates"].as_u64(), plain["fractional_gates"].as_u64()), (Some(6), Some(0)));
        assert_eq!((frac["two_qubit_gates"].as_u64(), frac["fractional_gates"].as_u64()), (Some(3), Some(3)));
        assert!(frac["qasm"].as_str().unwrap().contains("rzz(0.8"), "{}", frac["qasm"]);
        // IBM reads the circuit with Qiskit, which needs `rzz` defined (it is not in stdgates.inc).
        assert!(frac["qasm"].as_str().unwrap().contains("gate rzz(p0)") && !plain["qasm"].as_str().unwrap().contains("gate rzz"));
        // The model: the same program, with fewer gates, comes out closer to the ideal.
        let stop = AtomicBool::new(false);
        let (device, cal) = device_for("fake_kingston").unwrap();
        let cal = cal.unwrap();
        let program = compile_for_hardware(qaoa, &[]).unwrap();
        let ideal = ideal_counts(qaoa, &[], 20_000, &stop);
        let agree = |m: &BTreeMap<String, u64>| -> f64 {
            let total = |c: &BTreeMap<String, u64>| c.values().sum::<u64>() as f64;
            let (ti, tm) = (total(&ideal), total(m));
            ideal.keys().chain(m.keys()).collect::<std::collections::BTreeSet<_>>().iter()
                .map(|k| (ideal.get(*k).copied().unwrap_or(0) as f64 / ti).sqrt() * (m.get(*k).copied().unwrap_or(0) as f64 / tm).sqrt()).sum::<f64>().powi(2)
        };
        let mut seen = Vec::new();
        for wanted in [false, true] {
            let d = device.with_fractional(wanted);
            let v = translate_for(&program, "fake_kingston", &d, Some(&cal.quality), false, &Watch::default()).unwrap();
            let m = calibrated_counts(&program, &v, None, &cal, 20_000, work::NOISY_SECONDS, &stop).0;
            seen.push(agree(&m));
        }
        println!("agreement with the ideal: cz {:.4}, rzz {:.4}", seen[0], seen[1]);
        assert!(seen[1] > seen[0] - 0.002 && seen[1] > 0.95, "{seen:?}");
        // Twirling: readouts yes, gates no.
        let isa = translate_for(&program, "fake_kingston", &device.with_fractional(true), Some(&cal.quality), true, &Watch::default()).unwrap();
        let (options, applied) = sampler_options(Mitigation { twirling: true, ..Default::default() }, &isa);
        assert_eq!(options["twirling"], json!({"enable_gates": false, "enable_measure": true}));
        assert!(applied[0].contains("not twirled"), "{applied:?}");
        // Decisions at run time: IBM does not combine them with fractional gates.
        let decides = "qreg q[2]; creg c[2]; h q[0]; ctrl(q[0]) ry(0.7) q[1]; measure q[0] -> c[0]; if (c == 1) x q[1]; measure q[1] -> c[1];";
        let dynamic = prepare(decides, &[], "fake_kingston", false, true).unwrap();
        assert_eq!((dynamic["conditionals"].as_u64(), dynamic["fractional_gates"].as_u64()), (Some(1), Some(0)));
        // Without the device's offer, nothing changes.
        let old = Device { target: Arc::new(Target::line(4)), dynamic: true, fractional: false }.with_fractional(true);
        assert!(!old.target.fractional);
    }

    /// A sweep: one circuit per value in the same job, each with its own
    /// ideal result and model; expectation values too. Results come back one per circuit.
    #[test]
    fn a_parameter_swept_in_one_job() {
        let source = "param theta = 0.5;\nqreg q[2];\ncreg c[2];\nry(theta) q[0];\ncnot q[0], q[1];\nmeasure q -> c;\n";
        let values = vec![0.0, std::f64::consts::FRAC_PI_2, std::f64::consts::PI];
        let ask = Some(("theta".to_string(), values.clone()));
        let job = submit_with_ticket(source, &[], "fake_kingston", 2000, 30, Mitigation::default(), "sweep", true, "sweep-test", "", ask.clone(), 0).unwrap();
        let points = job["sweep"]["points"].as_array().unwrap();
        assert_eq!((job["sweep"]["name"].as_str(), points.len()), (Some("theta"), 3));
        let share = |p: &Value, bits: &str, series: &str| p["rows"].as_array().unwrap().iter().find(|r| r["bits"] == bits).map_or(0.0, |r| r[series].as_f64().unwrap() / 2000.0);
        assert_eq!((share(&points[0], "00", "ideal"), share(&points[2], "11", "ideal")), (1.0, 1.0));
        assert!((share(&points[1], "11", "ideal") - 0.5).abs() < 0.05);
        assert!(share(&points[2], "11", "model") > 0.9 && share(&points[2], "11", "model") < 1.0, "the model has noise");
        assert_eq!(points[1]["value"], json!(std::f64::consts::FRAC_PI_2));
        // Expectation values along the sweep: ⟨ZZ⟩ = 1 always, ⟨ZI⟩ = cos θ.
        let est = submit_with_ticket(source, &[], "fake_kingston", 2000, 30, Mitigation { trex: true, ..Default::default() }, "sweep", true, "sweep-test", "ZZ\nIZ", ask, 0).unwrap();
        let points = est["sweep"]["points"].as_array().unwrap();
        for (p, theta) in points.iter().zip(&values) {
            let rows = p["estimator"]["rows"].as_array().unwrap();
            assert!((rows[1]["exact"].as_f64().unwrap() - theta.cos()).abs() < 1e-6, "{p}");
            assert!((rows[0]["corrected"].as_f64().unwrap() - 1.0).abs() < 0.08, "{p}");
        }
        // What is refused, and why.
        let few = submit_with_ticket(source, &[], "fake_kingston", 100, 30, Mitigation::default(), "t", true, "sweep-test", "", Some(("theta".into(), vec![1.0])), 0).unwrap_err();
        assert!(few.contains("between 2 and"), "{few}");
        let none = submit_with_ticket(source, &[], "fake_kingston", 100, 30, Mitigation::default(), "t", true, "sweep-test", "", Some(("phi".into(), vec![1.0, 2.0])), 0).unwrap_err();
        assert!(none.contains("no `param phi`"), "{none}");
        // One result per circuit, in order.
        let results = json!({"results": [{"data": {"c": {"samples": ["0x0", "0x0"]}}}, {"data": {"c": {"samples": ["0x3"]}}}]});
        assert_eq!(decode_samples(&results, 2, None, 1).unwrap().get("11"), Some(&1));
        assert_eq!(decode_values(&json!({"results": [{"data": {"evs": [1.0]}}, {"data": {"evs": [0.2, 0.3]}}]}), 1), Some((vec![0.2, 0.3], None)));
    }

    /// What `reset` measures is not a result: such a program is measured whole at
    /// the end, and the hidden register is not shown.
    #[test]
    fn a_reset_leaves_no_trace_in_the_results() {
        let job = submit_with_ticket("OPENQASM 3.0; qubit[2] q; h q[0]; reset q[0]; x q[1];", &[], "fake_kingston", 500, 30, Mitigation::default(), "reset", true, "reset-test", "", None, 0).unwrap();
        let rows = job["rows"].as_array().unwrap();
        let ideal: Vec<_> = rows.iter().filter(|r| r["ideal"].as_u64() > Some(0)).collect();
        assert_eq!((ideal.len(), ideal[0]["bits"].as_str(), ideal[0]["ideal"].as_u64()), (1, Some("10"), Some(500)), "{job}");
        assert_eq!(ideal[0]["cregs"], json!([{"name": "meas", "value": 2}]));
        // With a measurement of its own, only that one is there.
        let job = submit_with_ticket("OPENQASM 3.0; qubit[2] q; bit[1] c; h q[0]; reset q[0]; x q[1]; c[0] = measure q[1];", &[], "fake_kingston", 500, 30, Mitigation::default(), "reset", true, "reset-test", "", None, 0).unwrap();
        assert_eq!(job["rows"].as_array().unwrap().iter().filter(|r| r["ideal"].as_u64() > Some(0)).count(), 1, "{job}");
        assert_eq!(job["rows"][0]["cregs"], json!([{"name": "c", "value": 1}]));
    }

    /// Only one branch of a decision runs: a qubit that waits loses its state for
    /// as long in either of them, and not twice.
    #[test]
    fn waiting_goes_on_across_the_branches() {
        let (_, cal) = device_for("fake_kingston").unwrap();
        let cal = cal.unwrap();
        // How much of `q[1]`'s superposition is lost along the path of each branch.
        let lost = |source: &str| -> [f64; 2] {
            let options = CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
            let program = compile_with(source, &options, CompileEnv::default()).unwrap();
            let sites = model_sites(&program, &[0, 1, 2], &cal);
            let find = |want: qr2_lang::Flow| program.ops.iter().position(|o| matches!(&o.kind, qr2_lang::OpKind::Flow { kind, .. } if *kind == want)).unwrap();
            let (a, b, c) = (find(qr2_lang::Flow::If), find(qr2_lang::Flow::Else), find(qr2_lang::Flow::EndIf));
            let sum = |r: std::ops::Range<usize>| r.flat_map(|k| &sites[k].decay).filter(|(q, _)| *q == 1).map(|(_, d)| -(1.0 - 2.0 * d.flip).ln()).sum::<f64>();
            let rest = sum(0..a + 1) + sum(c + 1..sites.len());
            [rest + sum(a + 1..b + 1), rest + sum(b + 1..c + 1)]
        };
        let program = |then: &str, other: &str| format!("qreg q[3]; creg c[2]; sx q[1]; measure q[0] -> c[0]; if (c[0] != 0) {{ {then} }} else {{ {other} }} sx q[1]; measure q[1] -> c[1];");
        let (x, many) = ("sx q[2];", "sx q[2]; ".repeat(400));
        let short = lost(&program(x, x));
        assert!((short[0] - short[1]).abs() < 1e-9 && short[0] > 0.0, "{short:?}");
        // The qubit itself in one branch, and in the other.
        let (one, two) = (lost(&program(&"sx q[1]; ".repeat(400), x)), lost(&program(x, &"sx q[1]; ".repeat(400))));
        assert!((one[0] - one[1]).abs() < 1e-6 && (two[0] - two[1]).abs() < 1e-6, "{one:?} {two:?}");
        assert!((one[0] - two[0]).abs() < 1e-6 && one[0] > short[0] * 1.5, "{one:?} {two:?} {short:?}");
        assert!(lost(&program(&many, x))[0] >= short[0]);
    }

    /// The list drops what has ended, never what is still at IBM; two jobs that
    /// start in the same millisecond do not share a name; and a cancelled job is
    /// asked for until it ends.
    #[test]
    fn the_list_keeps_what_is_still_running() {
        let job = |id: usize, status: &str| JobRecord { id: id.to_string(), status: status.into(), ..Default::default() };
        let mut jobs: Vec<JobRecord> = (0..MAX_JOBS + 3).map(|k| job(k, if k == MAX_JOBS + 2 || k == 0 { "Queued" } else { "Completed" })).collect();
        trim_jobs(&mut jobs, |j| j);
        assert_eq!(jobs.len(), MAX_JOBS);
        assert!(jobs[0].id == "0" && jobs.last().unwrap().id == (MAX_JOBS + 2).to_string());
        let mut waiting: Vec<JobRecord> = (0..MAX_JOBS + 3).map(|k| job(k, "Running")).collect();
        trim_jobs(&mut waiting, |j| j);
        assert_eq!(waiting.len(), MAX_JOBS + 3);
        let ids: std::collections::HashSet<String> = (0..1000).map(|_| local_id()).collect();
        assert_eq!(ids.len(), 1000);
        assert!(!is_final(CANCELLING));
        assert_eq!((still_cancelling(CANCELLING, "Queued"), still_cancelling(CANCELLING, "Completed"), still_cancelling("Queued", "Running")), (CANCELLING.into(), "Completed".into(), "Running".into()));
    }

    /// Jobs made elsewhere with different circuits: each keeps its own registers and observables.
    #[test]
    fn each_circuit_brought_in_is_read_on_its_own() {
        let stop = AtomicBool::new(false);
        let detail = json!({"id": "d9", "backend": "ibm_fez", "created": "2026-12-22T10:00:00.5Z", "program": {"id": "sampler"}, "state": {"status": "Completed"},
            "params": {"pubs": [["OPENQASM 3.0; bit[1] a; a[0] = measure $3;", null, 2], ["OPENQASM 3.0; include \"stdgates.inc\"; bit[2] two; x $5; two[1] = measure $5;", null, 2]]}});
        let results = json!({"results": [{"data": {"a": {"samples": ["0x0", "0x0"], "num_bits": 1}}}, {"data": {"two": {"samples": ["0x2", "0x2"], "num_bits": 2}}}]});
        let view = job_json(&imported_record(&detail, Some(&results), None, &stop).unwrap());
        assert_eq!(view["created"], "2026-12-22T10:00:00Z");
        assert_eq!(view["sweep"]["points"][0]["rows"][0]["cregs"], json!([{"name": "a", "value": 0}]));
        assert_eq!(view["sweep"]["points"][1]["rows"][0]["cregs"], json!([{"name": "two", "value": 2}]));
        // Observables: one circuit looks at a qubit without gates, which stays in |0>.
        let detail = json!({"id": "d8", "program": {"id": "estimator"}, "state": {"status": "Completed"},
            "params": {"pubs": [["OPENQASM 3.0; include \"stdgates.inc\"; x $1;", "IZI"], ["OPENQASM 3.0; include \"stdgates.inc\"; x $1;", "ZZI"]]}});
        let view = job_json(&imported_record(&detail, None, None, &stop).unwrap());
        let row = |k: usize| view["sweep"]["points"][k]["estimator"]["rows"][0].clone();
        assert_eq!((row(0)["observable"].as_str(), row(1)["observable"].as_str()), (Some("Z1"), Some("Z1 Z2")), "{view}");
        assert_eq!((row(0)["exact"].as_f64().map(f64::round), row(1)["exact"].as_f64().map(f64::round)), (Some(-1.0), Some(-1.0)), "{view}");
    }

    /// Jobs made elsewhere: their circuits, registers and observables are read
    /// as IBM keeps them, and OpenQASM circuits are simulated for the ideal.
    #[test]
    fn jobs_made_elsewhere_are_brought_in() {
        let (text, physical) = compact_physical("cz $142, $143; c[0] = measure $142; barrier $155;");
        assert_eq!((text.as_str(), physical), ("cz $0, $1; c[0] = measure $0; barrier $2;", vec![142, 143, 155]));
        let stop = AtomicBool::new(false);
        // Two circuits on one line each, as Qiskit writes them; two registers in the first.
        let bell = "OPENQASM 3.0; include \"stdgates.inc\"; bit[1] a; bit[1] b; rz(pi/2) $7; sx $7; rz(pi/2) $7; rz(pi/2) $8; sx $8; rz(pi/2) $8; cz $7, $8; rz(pi/2) $8; sx $8; rz(pi/2) $8; a[0] = measure $7; b[0] = measure $8;";
        let detail = json!({"id": "d1", "backend": "ibm_fez", "created": "2026-12-22T10:00:00.5Z", "program": {"id": "sampler"}, "state": {"status": "Completed"}, "cost": 60,
            "params": {"pubs": [[bell, null, 4], [{"__type__": "QuantumCircuit", "__value__": "UVBZ"}, null, 4]], "options": {}}});
        let results = json!({"results": [
            {"data": {"b": {"samples": ["0x1", "0x0", "0x1", "0x0"], "num_bits": 1}, "a": {"samples": ["0x1", "0x0", "0x1", "0x1"], "num_bits": 1}}},
            {"data": {"meas": {"samples": ["0x2", "0x2", "0x2", "0x0"], "num_bits": 2}}}]});
        let job = imported_record(&detail, Some(&results), Some(3.0), &stop).unwrap();
        assert!(job.imported && job.estimator.is_none());
        assert_eq!((job.shots, job.used_seconds, job.two_qubit_gates), (4, Some(3.0), 1));
        assert_eq!(job.cregs, vec![("a".to_string(), 0, 1), ("b".to_string(), 1, 1)], "in the order the circuit declares them");
        let sweep = job.sweep.as_ref().unwrap();
        assert_eq!((sweep.name.as_str(), sweep.points.len()), ("circuit", 2));
        let first = sweep.points[0].counts.as_ref().unwrap();
        assert_eq!((first.get("11"), first.get("00"), first.get("01")), (Some(&2), Some(&1), Some(&1)));
        assert_eq!(sweep.points[0].ideal.values().sum::<u64>(), 4, "{:?}", sweep.points[0].ideal);
        assert!(sweep.points[0].ideal.keys().all(|k| k == "00" || k == "11"));
        assert!(sweep.points[1].ideal.is_empty(), "QPY is not read here");
        assert_eq!(sweep.points[1].counts.as_ref().unwrap().get("10"), Some(&3));
        assert!(job.mitigation[0].contains("1 of 2 circuits"), "{:?}", job.mitigation);
        // An Estimator job: device-wide labels, written with the device's qubits.
        let label = |zs: &[usize]| (0..10).rev().map(|q| if zs.contains(&q) { 'Z' } else { 'I' }).collect::<String>();
        let est = json!({"id": "d2", "backend": "ibm_fez", "program": {"id": "estimator"}, "state": {"status": "Completed"},
            "params": {"pubs": [[bell.replace("a[0] = measure $7; b[0] = measure $8;", ""), [{label(&[7, 8]): 1.0}, {label(&[7]): 0.5, label(&[8]): -0.5}]]], "options": {}}});
        let values = json!({"results": [{"data": {"evs": [0.97, 0.01], "stds": [0.01, 0.01]}}]});
        let job = imported_record(&est, Some(&values), None, &stop).unwrap();
        let e = job.estimator.unwrap();
        assert_eq!(e.observables, vec!["Z7 Z8".to_string(), "0.5 Z7 - 0.5 Z8".to_string()]);
        assert!((e.exact[0] - 1.0).abs() < 1e-9 && e.exact[1].abs() < 1e-9, "{:?}", e.exact);
        assert_eq!(e.device, Some(vec![0.97, 0.01]));
        // What cannot be brought in.
        let other = imported_record(&json!({"program": {"id": "circuit-runner"}}), None, None, &stop).err().unwrap();
        assert!(other.contains("Only Sampler and Estimator"), "{other}");
        // Still waiting: no results yet, the registers come from the circuit.
        let waiting = imported_record(&json!({"id": "d3", "program": {"id": "sampler"}, "state": {"status": "Queued"}, "params": {"pubs": [[bell, null, 100]]}}), None, None, &stop).unwrap();
        assert_eq!((waiting.status.as_str(), waiting.counts.is_none(), waiting.n_clbits, waiting.shots), ("Queued", true, 2, 100));
    }

    /// A program's form gets every outcome, with each register's value as a
    /// local `shots` gives it, and the three series side by side.
    #[test]
    fn every_outcome_for_the_programs_form() {
        let bits = |pairs: &[(&str, u64)]| pairs.iter().map(|(b, n)| (b.to_string(), *n)).collect::<BTreeMap<_, _>>();
        let job = JobRecord {
            id: "j".into(), backend: "ibm_x".into(), shots: 10,
            cregs: vec![("a".into(), 0, 1), ("b".into(), 1, 2)],
            counts: Some(bits(&[("101", 6), ("000", 4)])),
            model: bits(&[("101", 7), ("011", 3)]),
            ideal: bits(&[("101", 10)]),
            ..Default::default()
        };
        let out = outcomes_json(&job);
        let all = out["outcomes"].as_array().unwrap();
        assert_eq!(all.len(), 3, "none left out: {out}");
        let five = all.iter().find(|o| o["bits"] == "101").unwrap();
        assert_eq!(five["cregs"], json!({"a": 1, "b": 2}));
        assert_eq!((five["device"].as_u64(), five["model"].as_u64(), five["ideal"].as_u64()), (Some(6), Some(7), Some(10)));
        assert_eq!(out["has_counts"], json!(true));
    }

    /// A snapshot written and read back gives the same device.
    #[test]
    fn a_snapshot_reads_back_as_it_was_written() {
        let device = Device { target: Arc::new(Target { n_qubits: 3, edges: vec![(1, 0), (1, 2), (0, 1)], fractional: false }), dynamic: true, fractional: false };
        let mut cal = DeviceCal { sx_seconds: 3.6e-8, read_seconds: 1.6e-6, updated: "2026-12-22T17:26:40Z".into(), ..Default::default() };
        cal.quality.cz_error = [((0, 1), 0.004969), ((1, 2), 0.001467)].into_iter().collect();
        cal.cz_seconds = [((0, 1), 6.8e-8), ((1, 2), 6.8e-8)].into_iter().collect();
        cal.quality.readout_error = vec![0.01086, 0.02, 0.0123456];
        cal.t1 = vec![2.339e-4, 1e-4, 5e-5];
        cal.t2 = vec![2.072e-4, 9e-5, 4e-5];
        cal.read0_given1 = vec![0.01367, 0.02, 0.01];
        cal.read1_given0 = vec![0.008057, 0.02, 0.01];
        cal.sx_error = vec![2.235e-4, 3e-4, 4e-4];
        let text = one_per_line(&snapshot_json("ibm_kingston", "Heron r2", &device, &cal));
        assert!(text.contains("\n    [0,1],\n"), "{text}");
        let back = from_snapshot(&text).unwrap();
        assert_eq!((back.name.as_str(), back.based_on.as_str(), back.processor.as_str()), ("fake_kingston", "ibm_kingston", "Heron r2"));
        assert_eq!(back.device.target.edges, vec![(0, 1), (1, 2)]);
        assert!(back.device.dynamic);
        assert_eq!(back.cal.quality.cz(1, 0), Some(0.004969));
        assert_eq!(back.cal.quality.readout_error[2], 0.01235, "4 significant digits");
        assert_eq!((back.cal.t1[0], back.cal.sx_seconds, back.cal.read_seconds, back.cal.updated.as_str()), (2.339e-4, 3.6e-8, 1.6e-6, "2026-12-22T17:26:40Z"));
        assert!(from_snapshot(&text.replace("\"n_qubits\": 3", "\"n_qubits\": 4")).is_err());
    }

    #[test]
    fn ibm_errors_are_explained() {
        // Real API responses (text trimmed).
        let gone = error_text(404, r#"{"errors":[{"code":1291,"message":"Job not found. Job ID: abc","solution":"Verify the job ID"}],"trace":"x"}"#);
        assert!(gone.contains("Remove it from the list"), "{gone}");
        assert!(error_text(404, r#"{"errors":[{"code":"not_found","message":"device not found"}]}"#).contains("Pick one from the list"));
        let native = explain(Some(1517), 0, "Failed to execute program: 'Circuit 0: The instruction h on qubits (0,) is not supported by the target system. -- Transpile your circuits");
        assert!(native.contains("translator") && !native.contains("Transpile"), "{native}");
        assert!(explain(Some(1250), 0, "Instance usage allocation exceeded").contains("Simulate here first"));
        assert!(error_text(429, "").contains("Wait a minute"));
        assert!(error_text(503, "<html>").contains("try again"));
        // Unknown errors are shown with their code and without the links part.
        let unknown = explain(Some(4242), 400, "Something new happened. -- see https://example.invalid");
        assert_eq!(unknown, "IBM reported: Something new happened. (IBM code 4242)");
        assert!(error_text(400, r#"{"errors":[{"message":"Provided API key could not be found."}]}"#).contains("44 characters"));
    }

    #[test]
    fn date_and_credential_summary() {
        assert!(iso_now().starts_with("20") && iso_now().ends_with('Z'));
        let creds = Credentials { api_key: "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH".into(), crn: "crn:v1:bluemix:public:quantum-computing:us-east:a/acct:1234-5678-instance::".into(), region: String::new() };
        let view = describe(&creds);
        assert_eq!(view["key_hint"], json!("EFGH"));
        assert!(!view.to_string().contains("abcdefgh"), "the full key never leaves");
        assert_eq!(error_text(401, "{}"), "IBM rejected the credentials. The API key may have been revoked: Disconnect and connect again with a new key.");
    }
}
