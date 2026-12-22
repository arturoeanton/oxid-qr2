//! Puente con **IBM Quantum Platform**: enviar un programa a una computadora
//! cuántica de verdad y traer los resultados.
//!
//! ## Dónde vive la credencial
//! La clave de API se guarda en `~/.config/oxid-qr2/ibm.json` con permisos
//! `600`, fuera de cualquier repositorio. El navegador la manda UNA vez, al
//! conectar; después sólo viaja de este proceso a IBM. Ninguna respuesta de
//! este módulo la devuelve: el IDE sólo ve sus últimos cuatro caracteres.
//!
//! ## Qué se manda a IBM
//! El circuito traducido a las compuertas nativas del dispositivo
//! ([`qr2_lang::isa`]) como OpenQASM 3, la cantidad de mediciones y nada más:
//! ni el código fuente, ni comentarios, ni nombres de archivos.
//!
//! ## API
//! REST de Qiskit Runtime: `POST /v1/jobs` con la primitiva `sampler`
//! (versión 2). La autenticación es un token IAM de IBM Cloud, que dura una
//! hora y se renueva solo.

use qr2_lang::isa::{to_isa_with, Calibration, IsaCircuit, Target};
use qr2_lang::{compile_with, CompileEnv, CompileOptions, Fusion, Program};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const IAM_URL: &str = "https://iam.cloud.ibm.com/identity/token";
const API_VERSION: &str = "2026-04-15";
/// Nombre con el que este cliente se identifica ante la API.
const USER_AGENT: &str = "quantum-rest-client/0.1";
/// Cuántos trabajos recuerda el historial local.
const MAX_JOBS: usize = 50;

#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub api_key: String,
    pub crn: String,
    /// `us` o `eu-de`.
    #[serde(default)]
    pub region: String,
}

/// Lo que se recuerda de cada trabajo enviado: lo necesario para leer sus
/// resultados (qué bit es de qué registro) y para compararlos con el ideal.
#[derive(Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: String,
    pub backend: String,
    pub title: String,
    pub created: String,
    pub shots: u64,
    pub n_clbits: usize,
    /// `(nombre, primer bit, tamaño)` de cada registro clásico.
    pub cregs: Vec<(String, u32, u32)>,
    pub qubits: usize,
    pub physical: Vec<u32>,
    pub two_qubit_gates: usize,
    pub two_qubit_depth: usize,
    pub swaps: usize,
    /// Resultado del simulador ideal con las mismas corridas (bits → veces).
    #[serde(default)]
    pub ideal: BTreeMap<String, u64>,
    #[serde(default)]
    pub status: String,
    /// El mismo circuito nativo simulado acá con las tasas de error
    /// publicadas del dispositivo (bits → veces).
    #[serde(default)]
    pub model: BTreeMap<String, u64>,
    /// Tasas usadas por ese modelo: (dos qubits, lectura).
    #[serde(default)]
    pub model_rates: Option<(f64, f64)>,
    /// El trabajo corrió sólo en esta computadora (no se envió a IBM).
    #[serde(default)]
    pub local: bool,
    /// El modelo usó la calibración de cada qubit (no las medianas del chip).
    #[serde(default)]
    pub model_calibrated: bool,
    /// Resultado del dispositivo, una vez que terminó (bits → veces).
    #[serde(default)]
    pub counts: Option<BTreeMap<String, u64>>,
    #[serde(default)]
    pub error: Option<String>,
}

fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("OXID_QR2_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    let base = std::env::var("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".config"));
    base.join("oxid-qr2")
}

/// Escribe un archivo que sólo su dueño puede leer.
fn write_private(name: &str, content: &str) -> Result<(), String> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let path = dir.join(name);
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        file.write_all(content.as_bytes()).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        Ok(())
    }
    #[cfg(not(unix))]
    std::fs::write(&path, content).map_err(|e| format!("Could not write {}: {e}", path.display()))
}

pub fn load_credentials() -> Option<Credentials> {
    let text = std::fs::read_to_string(config_dir().join("ibm.json")).ok()?;
    let creds: Credentials = serde_json::from_str(&text).ok()?;
    (!creds.api_key.is_empty() && !creds.crn.is_empty()).then_some(creds)
}

static STORE: Mutex<()> = Mutex::new(());

fn load_jobs() -> Vec<JobRecord> {
    std::fs::read_to_string(config_dir().join("ibm_jobs.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_jobs(jobs: &[JobRecord]) -> Result<(), String> {
    write_private("ibm_jobs.json", &serde_json::to_string(jobs).map_err(|e| e.to_string())?)
}

fn update_job(id: &str, change: impl FnOnce(&mut JobRecord)) -> Option<JobRecord> {
    let _guard = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut jobs = load_jobs();
    let job = jobs.iter_mut().find(|j| j.id == id)?;
    change(job);
    let out = job.clone();
    let _ = save_jobs(&jobs);
    Some(out)
}

// ─────────────────────────────── HTTP ───────────────────────────────

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(40)).user_agent(USER_AGENT).build()
}

/// Token IAM vigente: `(huella de la clave, token, vencimiento)`.
static TOKEN: Mutex<Option<(u64, String, Instant)>> = Mutex::new(None);

fn fingerprint(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// Mensaje legible de una respuesta de error de IBM: `{"errors": [{"message": …}]}`.
/// Explica un error de IBM en palabras llanas: qué pasó y qué hacer.
/// `code` es el número del registro de errores de IBM Quantum (si vino),
/// `http` el estado HTTP (0 si no aplica) y `message` el texto original.
/// Lo que no se reconoce se muestra tal cual, con su código.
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
        // El mensaje original puede traer varias frases y enlaces: alcanza con la primera.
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

/// Una llamada a la API de Qiskit Runtime. Devuelve `Null` si no hay cuerpo.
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

// ─────────────────────────── Estado y conexión ───────────────────────────

fn tail(text: &str, n: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(n)..].iter().collect()
}

/// Lo que el IDE puede saber de la credencial: que existe y cómo termina.
fn describe(creds: &Credentials) -> Value {
    // El CRN termina en `…:<id de instancia>::`.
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

/// Prueba la credencial contra IBM y, sólo si funciona, la guarda.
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

/// Olvida la credencial (el historial de trabajos queda).
pub fn disconnect() -> Value {
    let _ = std::fs::remove_file(config_dir().join("ibm.json"));
    *TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    status()
}

fn credentials() -> Result<Credentials, String> {
    load_credentials().ok_or_else(|| "Not connected to IBM Quantum.".to_string())
}

/// Dispositivos de la instancia y cuánto tiempo de cómputo queda.
pub fn devices() -> Result<Value, String> {
    let creds = credentials()?;
    let list = api(&creds, "GET", "/v1/backends", None)?;
    let devices: Vec<Value> = list["devices"]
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
    // El uso es informativo: si falla, los dispositivos se muestran igual.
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

// ───────────────────────── Preparar y enviar ─────────────────────────

/// Conectividad de cada dispositivo ya consultado (no cambia entre calibraciones).
static TARGETS: Mutex<Option<HashMap<String, Arc<Target>>>> = Mutex::new(None);

fn target_of(creds: &Credentials, backend: &str) -> Result<Arc<Target>, String> {
    if let Some(t) = TARGETS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(backend)) {
        return Ok(Arc::clone(t));
    }
    if backend.is_empty() || !backend.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err("Unknown device name.".into());
    }
    let config = api(creds, "GET", &format!("/v1/backends/{backend}/configuration"), None)?;
    let gates: Vec<&str> = config["basis_gates"].as_array().map(|g| g.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if let Some(missing) = ["cz", "rz", "sx", "x"].iter().find(|g| !gates.contains(g)) {
        return Err(format!("{backend} does not offer the `{missing}` gate. Only devices with native cz, rz, sx and x are supported for now."));
    }
    let edges = config["coupling_map"].as_array().map(|pairs| pairs.iter().filter_map(|p| Some((p[0].as_u64()? as u32, p[1].as_u64()? as u32))).collect()).unwrap_or_default();
    let target = Arc::new(Target { n_qubits: config["n_qubits"].as_u64().unwrap_or(0) as usize, edges });
    TARGETS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(backend.to_string(), Arc::clone(&target));
    Ok(target)
}

/// La última calibración de un dispositivo, qubit por qubit.
#[derive(Clone, Debug, Default)]
pub struct DeviceCal {
    /// Lo que usa la traducción para elegir qubits: error de cada `cz` y de cada lectura.
    pub quality: Calibration,
    /// Error del pulso `sx` de cada qubit (las `rz` son virtuales: no fallan).
    pub sx_error: Vec<f64>,
    /// Tiempos de relajación y de desfase de cada qubit, en segundos.
    pub t1: Vec<f64>,
    pub t2: Vec<f64>,
    /// Lectura asimétrica: P(leer 0 | era 1) y P(leer 1 | era 0).
    pub read0_given1: Vec<f64>,
    pub read1_given0: Vec<f64>,
    /// Duración de cada `cz` y del pulso `sx`, en segundos.
    pub cz_seconds: HashMap<(u32, u32), f64>,
    pub sx_seconds: f64,
    /// Cuándo calibró IBM por última vez (ISO-8601).
    pub updated: String,
}

static CALIBRATIONS: Mutex<Option<HashMap<String, (Instant, Arc<DeviceCal>)>>> = Mutex::new(None);

/// Convierte un valor con unidad de la API (`us`, `ns`, `ms`, `s`) a segundos.
fn seconds(value: f64, unit: &str) -> f64 {
    value * match unit {
        "ns" => 1e-9,
        "us" | "µs" | "μs" => 1e-6,
        "ms" => 1e-3,
        _ => 1.0,
    }
}

fn parse_calibration(props: &Value, n_qubits: usize) -> DeviceCal {
    let mut cal = DeviceCal { sx_seconds: 24e-9, updated: props["last_update_date"].as_str().unwrap_or("").to_string(), ..Default::default() };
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
        // Si falta el dato asimétrico, se usa el error de lectura promedio.
        if cal.read0_given1[q].is_nan() { cal.read0_given1[q] = cal.quality.readout_error[q]; }
        if cal.read1_given0[q].is_nan() { cal.read1_given0[q] = cal.quality.readout_error[q]; }
    }
    cal.t1 = per_qubit("T1", 100e-6, true);
    cal.t2 = per_qubit("T2", 100e-6, true);
    cal.sx_error = vec![3e-4; n];
    for gate in props["gates"].as_array().into_iter().flatten() {
        let on: Vec<u32> = gate["qubits"].as_array().map(|q| q.iter().filter_map(|x| x.as_u64().map(|x| x as u32)).collect()).unwrap_or_default();
        let error = field(&gate["parameters"], "gate_error").map(|(v, _)| v);
        let length = field(&gate["parameters"], "gate_length").map(|(v, unit)| seconds(v, &unit));
        match (gate["gate"].as_str(), on.as_slice()) {
            (Some("cz"), [a, b]) => {
                let key = (*a.min(b), *a.max(b));
                if let Some(e) = error {
                    // La API lista cada par en los dos sentidos: queda el peor.
                    let slot = cal.quality.cz_error.entry(key).or_insert(e);
                    *slot = slot.max(e);
                }
                if let Some(s) = length {
                    cal.cz_seconds.insert(key, s);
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

/// La calibración de `backend` (se vuelve a pedir cada diez minutos). Si IBM
/// no la entrega, `None`: la traducción sigue, sin elegir qubits por calidad.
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

/// Compila para hardware: todo en compuertas de a lo sumo dos qubits, sin fusionar.
fn compile_for_hardware(source: &str, params: &[(String, f64)]) -> Result<Program, String> {
    // Los paneles `ui` no viajan al dispositivo: cualquier archivo que pidan sirve vacío.
    let assets = |_: &str| Some(String::new());
    let env = CompileEnv { params, assets: Some(&assets) };
    let options = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 127, ..CompileOptions::exact() };
    compile_with(source, &options, env).map_err(|d| format!("Line {}: {}", d.line, d.msg))
}

fn summary(program: &Program, isa: &IsaCircuit, backend: &str, cal: Option<&DeviceCal>) -> Value {
    // Qué tan buenos son los qubits elegidos, contra lo típico del chip.
    let quality = cal.map(|cal| {
        let median = |mut v: Vec<f64>| {
            v.sort_by(|a, b| a.total_cmp(b));
            v.get(v.len() / 2).copied()
        };
        let mean = |v: Vec<f64>| if v.is_empty() { None } else { Some(v.iter().sum::<f64>() / v.len() as f64) };
        json!({
            "cz_error": mean(isa.physical.windows(2).filter_map(|w| cal.quality.cz(w[0], w[1])).collect()),
            "readout_error": mean(isa.physical.iter().filter_map(|q| cal.quality.readout(*q)).collect()),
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
        "one_qubit_pulses": isa.one_qubit_pulses,
        "two_qubit_depth": isa.two_qubit_depth,
        "swaps": isa.swaps,
        "measurements": isa.measurements,
    })
}

/// Traduce el programa para `backend` sin enviarlo: lo que el IDE muestra antes de confirmar.
pub fn prepare(source: &str, params: &[(String, f64)], backend: &str) -> Result<Value, String> {
    let creds = credentials()?;
    let program = compile_for_hardware(source, params)?;
    let target = target_of(&creds, backend)?;
    let cal = calibration_of(&creds, backend, target.n_qubits);
    let isa = to_isa_with(&program, &target, cal.as_deref().map(|c| &c.quality), true, true)?;
    let mut out = summary(&program, &isa, backend, cal.as_deref());
    out["qasm"] = json!(isa.qasm);
    Ok(out)
}

/// Bits clásicos como texto, con `c[0]` a la derecha (igual que el IDE).
fn bit_string(value: u64, n: usize) -> String {
    (0..n).rev().map(|i| if (value >> i) & 1 == 1 { '1' } else { '0' }).collect()
}

/// Lo mismo, en el simulador ideal: la referencia contra la que se compara el dispositivo.
fn ideal_counts(source: &str, params: &[(String, f64)], shots: u64) -> BTreeMap<String, u64> {
    let assets = |_: &str| Some(String::new());
    let options = CompileOptions { max_qubits: 24, ..CompileOptions::exact() };
    let Ok(program) = compile_with(source, &options, CompileEnv { params, assets: Some(&assets) }) else { return BTreeMap::new() };
    let n = program.n_clbits;
    let report = qr2_engine::run_shots(&Arc::new(program), qr2_engine::BackendKind::ExactSoa, &qr2_engine::EngineConfig::default(), None, 7, shots, 0, crate::system::default_guard_bytes());
    report.map(|r| r.counts.into_iter().map(|(bits, count)| (bit_string(bits, n), count)).collect()).unwrap_or_default()
}

/// Tasas de error medianas que IBM publica para `backend`: (dos qubits, lectura).
fn device_rates(creds: &Credentials, backend: &str) -> Option<(f64, f64)> {
    let list = api(creds, "GET", "/v1/backends", None).ok()?;
    let device = list["devices"].as_array()?.iter().find(|d| d["name"] == backend)?;
    let metric = |name: &str| device["performance_metrics"][name]["value"].as_f64();
    Some((metric("two_q_error_median")?, metric("readout_error_median")?))
}

/// Simula ACÁ el mismo circuito nativo que recibe el dispositivo, con un
/// modelo de ruido armado con sus tasas publicadas.
///
/// Es una aproximación gruesa, y conviene saber qué deja afuera: usa la
/// mediana del chip (no la calibración de cada qubit), trata todo error como
/// despolarización, y no modela la pérdida de estado mientras un qubit
/// espera (T1/T2) ni la interferencia entre vecinos. Sirve para ver si el
/// resultado del dispositivo es "el ruido esperable" o algo peor.
///
/// Las `rz` son virtuales en el hardware (no fallan) pero acá cuentan como
/// compuertas; por eso el error de un qubit se reparte: un pulso `sx` real
/// viene acompañado, en promedio, de dos `rz`.
fn model_counts(program: &Program, isa_virtual: &str, rates: (f64, f64), shots: u64) -> BTreeMap<String, u64> {
    let (two_qubit, readout) = rates;
    let noise = qr2_engine::NoiseModel { p1: two_qubit / 10.0 / 3.0, p2: two_qubit, readout };
    let options = CompileOptions { max_qubits: 24, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let Ok(native) = compile_with(isa_virtual, &options, CompileEnv::default()) else { return BTreeMap::new() };
    let n = program.n_clbits;
    let report = qr2_engine::run_shots(&Arc::new(native), qr2_engine::BackendKind::ExactSoa, &qr2_engine::EngineConfig::default(), Some(noise), 11, shots, 0, crate::system::default_guard_bytes());
    report.map(|r| r.counts.into_iter().map(|(bits, count)| (bit_string(bits, n), count)).collect()).unwrap_or_default()
}

/// El ruido de cada operación del circuito nativo, según la calibración de
/// los qubits físicos que le tocaron (`physical[i]` es el qubit `q[i]`).
///
/// Qué modela: el error de cada `cz` y de cada pulso `sx`/`x` como un Pauli
/// al azar (las `rz` son virtuales y no fallan), la lectura con sus dos
/// probabilidades distintas, y la pérdida de estado (T1, T2) de un qubit
/// mientras espera a que su compañero termine otra compuerta o a que llegue
/// la medición. Qué NO modela: interferencia entre vecinos, fugas fuera de
/// |0>/|1>, errores coherentes (todo error es un Pauli al azar), ni el
/// tiempo que dura la propia lectura.
fn model_sites(native: &Program, physical: &[u32], cal: &DeviceCal) -> Vec<qr2_engine::SiteNoise> {
    use qr2_lang::OpKind;
    let phys = |q: u32| physical.get(q as usize).copied().unwrap_or(q);
    let n = native.n_qubits;
    let mut clock = vec![0.0f64; n];
    let mut started = vec![false; n];
    // Probabilidades de X, Y, Z tras esperar `gap` segundos (canal de relajación «twirleado»).
    let idle = |q: u32, gap: f64| -> [f64; 3] {
        let (t1, t2) = (cal.t1.get(phys(q) as usize).copied().unwrap_or(100e-6), cal.t2.get(phys(q) as usize).copied().unwrap_or(100e-6));
        let px = (1.0 - (-gap / t1.max(1e-9)).exp()) / 4.0;
        let pz = ((1.0 - (-gap / t2.max(1e-9)).exp()) / 2.0 - px).max(0.0);
        [px, px, pz]
    };
    // Sincroniza los qubits de una operación: los que llegan antes esperan.
    let meet = |qubits: &[u32], duration: f64, site: &mut qr2_engine::SiteNoise, clock: &mut Vec<f64>, started: &mut Vec<bool>| {
        let start = qubits.iter().filter(|q| started[**q as usize]).map(|q| clock[*q as usize]).fold(0.0, f64::max);
        for &q in qubits {
            let gap = start - clock[q as usize];
            // Un qubit que todavía no hizo nada está en |0>: esperar no lo daña.
            if started[q as usize] && gap > 0.0 {
                site.idle.push((q, idle(q, gap)));
            }
            started[q as usize] = true;
            clock[q as usize] = start + duration;
        }
    };
    native.ops.iter().map(|op| {
        let mut site = qr2_engine::SiteNoise::default();
        match &op.kind {
            OpKind::Gate { m, target, controls, .. } => match controls.as_slice() {
                [] if m[0][1].norm_sqr() < 1e-18 && m[1][0].norm_sqr() < 1e-18 => {} // `rz`: virtual
                [] => {
                    // Error promedio de la compuerta → probabilidad de un Pauli: × (d+1)/d con d = 2.
                    site.depolarize = (cal.sx_error.get(phys(*target) as usize).copied().unwrap_or(3e-4) * 1.5).min(1.0);
                    meet(&[*target], cal.sx_seconds, &mut site, &mut clock, &mut started);
                }
                [c] => {
                    let (a, b) = (phys(*c), phys(*target));
                    site.depolarize = (cal.quality.cz(a, b).unwrap_or(0.003) * 1.25).min(1.0);
                    meet(&[*c, *target], cal.cz_seconds.get(&(a.min(b), a.max(b))).copied().unwrap_or(84e-9), &mut site, &mut clock, &mut started);
                }
                _ => {}
            },
            OpKind::Measure { q, .. } => {
                // Las lecturas se hacen juntas: cada qubit espera hasta el final de la última compuerta.
                let end = clock.iter().copied().fold(0.0, f64::max);
                if started[*q as usize] && end > clock[*q as usize] {
                    site.idle.push((*q, idle(*q, end - clock[*q as usize])));
                    clock[*q as usize] = end;
                }
                let p = phys(*q) as usize;
                site.flip = [cal.read1_given0.get(p).copied().unwrap_or(0.01), cal.read0_given1.get(p).copied().unwrap_or(0.01)];
            }
            _ => {}
        }
        site
    }).collect()
}

/// Simula acá el circuito nativo con el ruido calibrado de sus qubits.
fn calibrated_counts(program: &Program, isa_virtual: &IsaCircuit, cal: &DeviceCal, shots: u64) -> BTreeMap<String, u64> {
    let options = CompileOptions { max_qubits: 24, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let Ok(native) = compile_with(&isa_virtual.qasm, &options, CompileEnv::default()) else { return BTreeMap::new() };
    // Cada corrida es una simulación completa: si es demasiado trabajo, no hay modelo.
    if (native.ops.len() as f64) * (shots as f64) * (1u64 << native.n_qubits.min(40)) as f64 > 4e10 {
        return BTreeMap::new();
    }
    let sites = model_sites(&native, &isa_virtual.physical, cal);
    let n = program.n_clbits;
    let report = qr2_engine::run_shots_sites(&Arc::new(native), qr2_engine::BackendKind::ExactSoa, &qr2_engine::EngineConfig::default(), &sites, 11, shots, crate::system::default_guard_bytes());
    report.map(|r| r.counts.into_iter().map(|(bits, count)| (bit_string(bits, n), count)).collect()).unwrap_or_default()
}

/// Segundos desde 1970 como fecha ISO-8601 (UTC), sin dependencias.
fn iso_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Algoritmo civil de Howard Hinnant (días → año-mes-día).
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

/// Envía el programa a `backend` (consume tiempo de cómputo de la instancia)
/// o, con `local`, sólo lo simula acá con el ruido de ese dispositivo.
pub fn submit(source: &str, params: &[(String, f64)], backend: &str, shots: u64, title: &str, local: bool) -> Result<Value, String> {
    let creds = credentials()?;
    if !(1..=100_000).contains(&shots) {
        return Err("Shots must be between 1 and 100,000.".into());
    }
    let program = compile_for_hardware(source, params)?;
    if program.n_clbits > 64 {
        return Err("Programs with more than 64 classical bits cannot be sent yet.".into());
    }
    let target = target_of(&creds, backend)?;
    let cal = calibration_of(&creds, backend, target.n_qubits);
    let quality = cal.as_deref().map(|c| &c.quality);
    let isa = to_isa_with(&program, &target, quality, true, true)?;
    // El mismo circuito con nombres `q[i]`, para simularlo acá con ruido.
    // Con calibración por qubit, el modelo usa las tasas de los qubits
    // elegidos; si IBM no la entregó, las medianas del chip.
    let virtual_isa = if program.n_qubits <= 24 { to_isa_with(&program, &target, quality, false, true).ok() } else { None };
    let mean = |v: Vec<f64>| if v.is_empty() { None } else { Some(v.iter().sum::<f64>() / v.len() as f64) };
    let (model, rates, calibrated) = match (&virtual_isa, cal.as_deref()) {
        (Some(v), Some(cal)) => {
            let two = mean(isa.physical.windows(2).filter_map(|w| cal.quality.cz(w[0], w[1])).collect());
            let read = mean(isa.physical.iter().filter_map(|q| cal.quality.readout(*q)).collect());
            (calibrated_counts(&program, v, cal, shots), read.map(|r| (two.unwrap_or(0.0), r)), true)
        }
        (Some(v), None) => {
            let rates = device_rates(&creds, backend);
            (rates.map(|r| model_counts(&program, &v.qasm, r, shots)).unwrap_or_default(), rates, false)
        }
        _ => (BTreeMap::new(), None, false),
    };
    let id = if local {
        if model.is_empty() {
            return Err("This program is too large to simulate here with the device's noise (more than 24 qubits, or too many shots for its size). Try fewer shots.".into());
        }
        format!("local-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0))
    } else {
        let body = json!({"program_id": "sampler", "backend": backend, "params": {"pubs": [[isa.qasm, Value::Null, shots]], "options": {}, "version": 2}});
        let answer = api(&creds, "POST", "/v1/jobs", Some(&body))?;
        answer["id"].as_str().ok_or("IBM accepted the job but returned no identifier.")?.to_string()
    };
    let record = JobRecord {
        id: id.clone(),
        model,
        model_rates: rates,
        model_calibrated: calibrated,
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
        two_qubit_depth: isa.two_qubit_depth,
        swaps: isa.swaps,
        ideal: ideal_counts(source, params, shots),
        status: if local { "Simulated".into() } else { "Queued".into() },
        counts: None,
        error: None,
    };
    {
        let _guard = STORE.lock().unwrap_or_else(|e| e.into_inner());
        let mut jobs = load_jobs();
        jobs.insert(0, record.clone());
        jobs.truncate(MAX_JOBS);
        save_jobs(&jobs)?;
    }
    Ok(job_json(&record))
}

// ───────────────────────────── Trabajos ─────────────────────────────

fn is_final(status: &str) -> bool {
    matches!(status, "Completed" | "Failed" | "Simulated") || status.starts_with("Cancelled")
}

/// Un trabajo como lo ve el IDE: con las filas del histograma ya armadas.
fn job_json(job: &JobRecord) -> Value {
    // Por resultado: (dispositivo, ideal, modelo local con ruido).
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
            let cregs: Vec<Value> = job.cregs.iter().map(|(name, start, size)| json!({"name": name, "value": (value >> start) & ((1u64 << (*size).min(63)) - 1)})).collect();
            json!({"bits": bits, "device": device, "ideal": ideal, "model": model, "cregs": cregs})
        })
        .collect();
    // Fidelidad clásica (Hellinger) entre dos distribuciones: 1 = idénticas.
    let agreement = |a: &BTreeMap<String, u64>, b: &BTreeMap<String, u64>| {
        let (total_a, total_b) = (a.values().sum::<u64>().max(1) as f64, b.values().sum::<u64>().max(1) as f64);
        let overlap: f64 = a.iter().map(|(bits, n)| (*n as f64 / total_a * *b.get(bits).unwrap_or(&0) as f64 / total_b).sqrt()).sum();
        overlap * overlap
    };
    let fidelity = job.counts.as_ref().filter(|_| !job.ideal.is_empty()).map(|counts| agreement(counts, &job.ideal));
    let model_fidelity = (!job.model.is_empty() && !job.ideal.is_empty()).then(|| agreement(&job.model, &job.ideal));
    let model_vs_device = job.counts.as_ref().filter(|_| !job.model.is_empty()).map(|counts| agreement(counts, &job.model));
    json!({
        "id": job.id, "backend": job.backend, "title": job.title, "created": job.created, "shots": job.shots,
        "status": job.status, "final": is_final(&job.status), "error": job.error,
        "qubits": job.qubits, "physical": job.physical, "two_qubit_gates": job.two_qubit_gates,
        "two_qubit_depth": job.two_qubit_depth, "swaps": job.swaps,
        "has_ideal": !job.ideal.is_empty(), "has_counts": job.counts.is_some(),
        "rows": rows, "hidden_rows": list.len() - shown, "fidelity": fidelity,
        "local": job.local, "model_calibrated": job.model_calibrated, "has_model": !job.model.is_empty(), "model_fidelity": model_fidelity, "model_vs_device": model_vs_device,
        "model_rates": job.model_rates.map(|(two, read)| json!({"two_qubit": two, "readout": read})),
    })
}

/// Historial local, tal como quedó la última vez que se consultó cada trabajo.
pub fn jobs() -> Value {
    json!(load_jobs().iter().map(job_json).collect::<Vec<_>>())
}

/// Muestras del sampler: una cadena hexadecimal por corrida (`"0x3"`).
fn decode_samples(results: &Value, n_clbits: usize) -> Option<BTreeMap<String, u64>> {
    let data = results["results"][0]["data"].as_object()?;
    let samples = data.get("c").or_else(|| data.values().next())?["samples"].as_array()?;
    let mut counts = BTreeMap::new();
    for s in samples {
        let value = u64::from_str_radix(s.as_str()?.trim_start_matches("0x"), 16).ok()?;
        *counts.entry(bit_string(value, n_clbits)).or_insert(0) += 1;
    }
    Some(counts)
}

/// Consulta el estado de un trabajo en IBM y, si terminó, trae los resultados.
pub fn refresh(id: &str) -> Result<Value, String> {
    let known = load_jobs().into_iter().find(|j| j.id == id).ok_or("That job is not in the local history.")?;
    if known.local || (is_final(&known.status) && (known.counts.is_some() || known.status != "Completed")) {
        return Ok(job_json(&known));
    }
    let creds = credentials()?;
    let remote = api(&creds, "GET", &format!("/v1/jobs/{id}?exclude_params=true"), None)?;
    let status = remote["state"]["status"].as_str().or(remote["status"].as_str()).unwrap_or("Queued").to_string();
    let reason_code = remote["state"]["reason_code"].as_i64();
    let reason = remote["state"]["reason"].as_str().map(|text| explain(reason_code, 0, text));
    let counts = if status == "Completed" {
        let results = api(&creds, "GET", &format!("/v1/jobs/{id}/results"), None)?;
        Some(decode_samples(&results, known.n_clbits).ok_or("IBM returned results in a format this version does not understand.")?)
    } else {
        None
    };
    let updated = update_job(id, |job| {
        job.status = status.clone();
        job.error = if status == "Failed" { reason.clone().or(Some("The device reported a failure.".into())) } else { None };
        if counts.is_some() {
            job.counts = counts.clone();
        }
    });
    updated.map(|j| job_json(&j)).ok_or_else(|| "That job is not in the local history.".into())
}

pub fn cancel(id: &str) -> Result<Value, String> {
    if id.starts_with("local-") {
        return Err("A local simulation has nothing to cancel.".into());
    }
    let creds = credentials()?;
    api(&creds, "POST", &format!("/v1/jobs/{id}/cancel"), None)?;
    update_job(id, |job| job.status = "Cancelled".into()).map(|j| job_json(&j)).ok_or_else(|| "That job is not in the local history.".into())
}

/// Quita un trabajo del historial local (no lo borra de IBM).
pub fn forget(id: &str) -> Value {
    let _guard = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut jobs = load_jobs();
    jobs.retain(|j| j.id != id);
    let _ = save_jobs(&jobs);
    json!(jobs.iter().map(job_json).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn las_muestras_se_cuentan_y_se_reparten_en_registros() {
        let results = json!({"results": [{"data": {"c": {"samples": ["0x3", "0x0", "0x3", "0x5"], "num_bits": 3}}}]});
        let counts = decode_samples(&results, 3).unwrap();
        assert_eq!(counts.get("011"), Some(&2));
        assert_eq!(counts.get("101"), Some(&1));
        let job = JobRecord {
            id: "x".into(), backend: "b".into(), title: "t".into(), created: iso_now(), shots: 4, n_clbits: 3,
            cregs: vec![("a".into(), 0, 2), ("b".into(), 2, 1)], qubits: 3, physical: vec![0, 1, 2],
            two_qubit_gates: 1, two_qubit_depth: 1, swaps: 0, model: BTreeMap::new(), model_rates: None, local: false, model_calibrated: false,
            ideal: [("011".to_string(), 2u64), ("000".to_string(), 2u64)].into_iter().collect(),
            status: "Completed".into(), counts: Some(counts), error: None,
        };
        let view = job_json(&job);
        let row = view["rows"].as_array().unwrap().iter().find(|r| r["bits"] == "101").unwrap();
        assert_eq!((row["cregs"][0]["value"].clone(), row["cregs"][1]["value"].clone()), (json!(1), json!(1)));
        // Coincidencia parcial: √(0.5·0.5) + √(0.25·0.5) al cuadrado.
        let expected = (0.5f64 + (0.125f64).sqrt()).powi(2);
        assert!((view["fidelity"].as_f64().unwrap() - expected).abs() < 1e-9);
    }

    #[test]
    fn los_errores_de_ibm_se_explican() {
        // Respuestas reales de la API (texto recortado).
        let gone = error_text(404, r#"{"errors":[{"code":1291,"message":"Job not found. Job ID: abc","solution":"Verify the job ID"}],"trace":"x"}"#);
        assert!(gone.contains("Remove it from the list"), "{gone}");
        assert!(error_text(404, r#"{"errors":[{"code":"not_found","message":"device not found"}]}"#).contains("Pick one from the list"));
        let native = explain(Some(1517), 0, "Failed to execute program: 'Circuit 0: The instruction h on qubits (0,) is not supported by the target system. -- Transpile your circuits");
        assert!(native.contains("translator") && !native.contains("Transpile"), "{native}");
        assert!(explain(Some(1250), 0, "Instance usage allocation exceeded").contains("Simulate here first"));
        assert!(error_text(429, "").contains("Wait a minute"));
        assert!(error_text(503, "<html>").contains("try again"));
        // Lo desconocido se muestra con su código y sin la parte de enlaces.
        let unknown = explain(Some(4242), 400, "Something new happened. -- see https://example.invalid");
        assert_eq!(unknown, "IBM reported: Something new happened. (IBM code 4242)");
        assert!(error_text(400, r#"{"errors":[{"message":"Provided API key could not be found."}]}"#).contains("44 characters"));
    }

    #[test]
    fn la_fecha_y_el_resumen_de_la_credencial() {
        assert!(iso_now().starts_with("20") && iso_now().ends_with('Z'));
        let creds = Credentials { api_key: "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH".into(), crn: "crn:v1:bluemix:public:quantum-computing:us-east:a/acct:1234-5678-instance::".into(), region: String::new() };
        let view = describe(&creds);
        assert_eq!(view["key_hint"], json!("EFGH"));
        assert!(!view.to_string().contains("abcdefgh"), "la clave nunca sale completa");
        assert_eq!(error_text(401, "{}"), "IBM rejected the credentials. The API key may have been revoked: Disconnect and connect again with a new key.");
    }
}
