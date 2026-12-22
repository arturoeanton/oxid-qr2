//! Rutas HTTP y puente WebSocket ↔ hilo de sesión.

use crate::session::{Outgoing, Session};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::extract::Path;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

// Assets embebidos: el binario es autosuficiente (sin Node, sin bundler).
const INDEX_HTML: &str = include_str!("../../../static/index.html");
const STYLE_CSS: &str = include_str!("../../../static/style.css");
const LAYOUT_JS: &str = include_str!("../../../static/layout.js");
const APP_JS: &str = include_str!("../../../static/app.js");
const IBM_JS: &str = include_str!("../../../static/ibm.js");
const A11Y_JS: &str = include_str!("../../../static/a11y.js");
/// Los módulos de `app.js` (`static/js/`), servidos en `/js/<nombre>`.
const JS_MODULES: &[(&str, &str)] = &[
    ("chrome.js", include_str!("../../../static/js/chrome.js")),
    ("circuit.js", include_str!("../../../static/js/circuit.js")),
    ("editor.js", include_str!("../../../static/js/editor.js")),
    ("engine.js", include_str!("../../../static/js/engine.js")),
    ("log.js", include_str!("../../../static/js/log.js")),
    ("panel.js", include_str!("../../../static/js/panel.js")),
    ("projects.js", include_str!("../../../static/js/projects.js")),
    ("protocol.js", include_str!("../../../static/js/protocol.js")),
    ("qubits.js", include_str!("../../../static/js/qubits.js")),
    ("session.js", include_str!("../../../static/js/session.js")),
    ("spectrum.js", include_str!("../../../static/js/spectrum.js")),
    ("state.js", include_str!("../../../static/js/state.js")),
];

pub fn router() -> Router {
    Router::new()
        .route("/", get(|| async { asset("text/html; charset=utf-8", INDEX_HTML) }))
        .route("/style.css", get(|| async { asset("text/css; charset=utf-8", STYLE_CSS) }))
        .route("/layout.js", get(|| async { asset("text/javascript; charset=utf-8", LAYOUT_JS) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", APP_JS) }))
        .route("/ibm.js", get(|| async { asset("text/javascript; charset=utf-8", IBM_JS) }))
        .route("/a11y.js", get(|| async { asset("text/javascript; charset=utf-8", A11Y_JS) }))
        .route("/js/{name}", get(|Path(name): Path<String>| async move {
            match JS_MODULES.iter().find(|(file, _)| *file == name) {
                Some((_, body)) => asset("text/javascript; charset=utf-8", body),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }))
        .route("/api/examples", get(examples))
        .route("/api/system", get(|| async { Json(crate::system::info()) }))
        .route("/ws", get(upgrade))
        .route("/api/ibm/status", get(|h: HeaderMap| ibm(h, |_| Ok(crate::ibm::status()), Value::Null)))
        .route("/api/ibm/connect", post(|h: HeaderMap, Json(b): Json<Value>| ibm(h, |b| crate::ibm::connect(text(b, "api_key"), text(b, "crn"), text(b, "region")), b)))
        .route("/api/ibm/disconnect", post(|h: HeaderMap| ibm(h, |_| Ok(crate::ibm::disconnect()), Value::Null)))
        .route("/api/ibm/devices", get(|h: HeaderMap| ibm(h, |_| crate::ibm::devices(), Value::Null)))
        .route("/api/ibm/prepare", post(|h: HeaderMap, Json(b): Json<Value>| ibm(h, |b| crate::ibm::prepare(text(b, "source"), &params(b), text(b, "backend")), b)))
        .route("/api/ibm/jobs", get(|h: HeaderMap| ibm(h, |_| Ok(crate::ibm::jobs()), Value::Null)).post(|h: HeaderMap, Json(b): Json<Value>| {
            ibm(h, |b| crate::ibm::submit(text(b, "source"), &params(b), text(b, "backend"), b["shots"].as_u64().unwrap_or(0), text(b, "title"), b["local"] == true), b)
        }))
        .route("/api/ibm/jobs/{id}", get(|h: HeaderMap, Path(id): Path<String>| ibm(h, |id| crate::ibm::refresh(text(id, "id")), json!({"id": id}))))
        .route("/api/ibm/jobs/{id}/cancel", post(|h: HeaderMap, Path(id): Path<String>| ibm(h, |id| crate::ibm::cancel(text(id, "id")), json!({"id": id}))))
        .route("/api/ibm/jobs/{id}/forget", post(|h: HeaderMap, Path(id): Path<String>| ibm(h, |id| Ok(crate::ibm::forget(text(id, "id"))), json!({"id": id}))))
}

fn text<'a>(body: &'a Value, key: &str) -> &'a str {
    body[key].as_str().unwrap_or("")
}

/// `{"params": {"nombre": 1.5}}` → lista de parámetros del programa.
fn params(body: &Value) -> Vec<(String, f64)> {
    body["params"].as_object().map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()?))).collect()).unwrap_or_default()
}

/// Envoltorio de las rutas de IBM: sólo páginas de este servidor, trabajo
/// bloqueante (HTTPS) fuera del reactor, y siempre `{ok, value | error}`.
async fn ibm(headers: HeaderMap, work: impl FnOnce(&Value) -> Result<Value, String> + Send + 'static, input: Value) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "origen no permitido").into_response();
    }
    let outcome = tokio::task::spawn_blocking(move || work(&input)).await.unwrap_or_else(|_| Err("Internal error while talking to IBM Quantum.".into()));
    Json(match outcome {
        Ok(value) => json!({"ok": true, "value": value}),
        Err(error) => json!({"ok": false, "error": error}),
    })
    .into_response()
}

fn asset(mime: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

async fn examples() -> Json<Value> {
    let list: Vec<Value> = crate::examples::every()
        .into_iter()
        .map(|e| json!({"id": e.id, "file": e.file, "lang": e.lang, "title": e.title, "backend": e.backend, "noise": e.noise, "card": e.card, "next": e.next, "source": e.source}))
        .collect();
    Json(json!(list))
}

/// ¿El pedido viene de una página servida por este mismo servidor?
///
/// Los navegadores mandan `Origin` en todo handshake WebSocket y CORS no
/// aplica a WebSockets, así que este chequeo es la única barrera contra (1)
/// otra web abierta en el navegador y (2) el panel `ui` de un programa, que
/// corre en un iframe aislado de origen opaco (`Origin: null`): el panel sólo
/// puede hablar con el motor a través del puente `postMessage` del IDE.
/// Los clientes que no son navegadores (tests, scripts) no mandan `Origin`.
pub fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return true };
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")).is_some_and(|o| !host.is_empty() && o == host)
}

async fn upgrade(headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "origen no permitido").into_response();
    }
    ws.on_upgrade(socket)
}

/// Un hilo de SO por conexión hace la simulación; esta tarea async sólo
/// transporta mensajes en ambos sentidos.
async fn socket(mut ws: WebSocket) {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<String>();
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Outgoing>();
    std::thread::Builder::new()
        .name("qr2-session".into())
        .spawn(move || Session::new(out_tx).run(cmd_rx))
        .expect("no se pudo crear el hilo de sesión");
    loop {
        tokio::select! {
            incoming = ws.recv() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    if cmd_tx.send(text.to_string()).is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            outgoing = out_rx.recv() => {
                let msg = match outgoing {
                    Some(Outgoing::Json(s)) => Message::Text(s.into()),
                    Some(Outgoing::Frame(b)) => Message::Binary(b.into()),
                    None => break,
                };
                if ws.send(msg).await.is_err() {
                    break;
                }
            }
        }
    }
    // Al soltar `cmd_tx` el hilo de sesión termina y libera el statevector.
}
