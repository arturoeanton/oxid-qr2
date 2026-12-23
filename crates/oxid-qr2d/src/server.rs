//! HTTP routes, and the bridge between a WebSocket and its session thread.

use crate::ibm::config_dir;
use crate::session::{Outgoing, Session};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::extract::{DefaultBodyLimit, Path, Request};
use axum::middleware::{from_fn, Next};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};

// Embedded assets: the binary is self-contained (no Node, no bundler).
const INDEX_HTML: &str = include_str!("../../../static/index.html");
const STYLE_CSS: &str = include_str!("../../../static/style.css");
const LAYOUT_JS: &str = include_str!("../../../static/layout.js");
const APP_JS: &str = include_str!("../../../static/app.js");
const IBM_JS: &str = include_str!("../../../static/ibm.js");
const IONQ_JS: &str = include_str!("../../../static/ionq.js");
const A11Y_JS: &str = include_str!("../../../static/a11y.js");
/// The modules of `app.js` (`static/js/`), served at `/js/<name>`.
const JS_MODULES: &[(&str, &str)] = &[
    ("ask.js", include_str!("../../../static/js/ask.js")),
    ("assistant.js", include_str!("../../../static/js/assistant.js")),
    ("assistant_context.js", include_str!("../../../static/js/assistant_context.js")),
    ("assistant_settings.js", include_str!("../../../static/js/assistant_settings.js")),
    ("assistant_tools.js", include_str!("../../../static/js/assistant_tools.js")),
    ("markdown.js", include_str!("../../../static/js/markdown.js")),
    ("chrome.js", include_str!("../../../static/js/chrome.js")),
    ("compare.js", include_str!("../../../static/js/compare.js")),
    ("circuit.js", include_str!("../../../static/js/circuit.js")),
    ("drafts.js", include_str!("../../../static/js/drafts.js")),
    ("exercises.js", include_str!("../../../static/js/exercises.js")),
    ("editor.js", include_str!("../../../static/js/editor.js")),
    ("engine.js", include_str!("../../../static/js/engine.js")),
    ("footer.js", include_str!("../../../static/js/footer.js")),
    ("lesson_note.js", include_str!("../../../static/js/lesson_note.js")),
    ("log.js", include_str!("../../../static/js/log.js")),
    ("picker.js", include_str!("../../../static/js/picker.js")),
    ("panel.js", include_str!("../../../static/js/panel.js")),
    ("projects.js", include_str!("../../../static/js/projects.js")),
    ("protocol.js", include_str!("../../../static/js/protocol.js")),
    ("qubits.js", include_str!("../../../static/js/qubits.js")),
    ("runs.js", include_str!("../../../static/js/runs.js")),
    ("search.js", include_str!("../../../static/js/search.js")),
    ("session.js", include_str!("../../../static/js/session.js")),
    ("remote.js", include_str!("../../../static/js/remote.js")),
    ("remote_form.js", include_str!("../../../static/js/remote_form.js")),
    ("spectrum.js", include_str!("../../../static/js/spectrum.js")),
    ("sweep.js", include_str!("../../../static/js/sweep.js")),
    ("state.js", include_str!("../../../static/js/state.js")),
    ("svg.js", include_str!("../../../static/js/svg.js")),
    ("translation.js", include_str!("../../../static/js/translation.js")),
    ("explain.js", include_str!("../../../static/js/explain.js")),
    ("twin.js", include_str!("../../../static/js/twin.js")),
    ("typing.js", include_str!("../../../static/js/typing.js")),
    ("store.js", include_str!("../../../static/js/store.js")),
    ("theme.js", include_str!("../../../static/js/theme.js")),
];

pub fn router() -> Router {
    Router::new()
        .route("/", get(index))
        .route("/style.css", get(|| async { asset("text/css; charset=utf-8", STYLE_CSS) }))
        .route("/layout.js", get(|| async { asset("text/javascript; charset=utf-8", LAYOUT_JS) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", APP_JS) }))
        .route("/ibm.js", get(|| async { asset("text/javascript; charset=utf-8", IBM_JS) }))
        .route("/ionq.js", get(|| async { asset("text/javascript; charset=utf-8", IONQ_JS) }))
        .route("/a11y.js", get(|| async { asset("text/javascript; charset=utf-8", A11Y_JS) }))
        .route("/js/{name}", get(|Path(name): Path<String>| async move {
            match JS_MODULES.iter().find(|(file, _)| *file == name) {
                Some((_, body)) => asset("text/javascript; charset=utf-8", body),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }))
        .route("/api/explain", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, crate::session::explain, b)))
        .route("/api/translate", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, crate::session::translate, b)))
        .route("/qr2.inc", get(|| async { asset("text/plain; charset=utf-8", qr2_lang::qasm::QR2_INC) }))
        .route("/api/examples", get(examples))
        .route("/api/examples/forms/{name}", get(|Path(name): Path<String>| async move {
            match crate::examples::form(&name) {
                // Text for the page to compare, never a page of its own.
                Some(html) => asset("text/plain; charset=utf-8", html),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }))
        .route("/api/exercises", get(|| async { Json(crate::exercises::list()) }))
        .route("/api/exercises/{id}/check", post(|h: HeaderMap, Path(id): Path<String>, Json(b): Json<Value>| {
            guarded(h, |b| crate::exercises::check(text(b, "id"), text(b, "source")).map(|v| v.json()), json!({"id": id, "source": b["source"]}))
        }))
        .route("/api/system", get(|| async { Json(crate::system::info()) }))
        .route("/ws", get(upgrade))
        .route("/api/store/{table}", delete(|h: HeaderMap, Path(t): Path<String>| guarded(h, |t| saved(crate::store::clear(&config_dir(), text(t, "table"))), json!({"table": t}))))
        .route("/api/store/{table}/{key}", put(|h: HeaderMap, Path((t, k)): Path<(String, String)>, Json(v): Json<Value>| {
            guarded(h, |b| saved(crate::store::put(&config_dir(), text(b, "table"), text(b, "key"), &b["value"])), json!({"table": t, "key": k, "value": v}))
        }).delete(|h: HeaderMap, Path((t, k)): Path<(String, String)>| {
            guarded(h, |b| saved(crate::store::delete(&config_dir(), text(b, "table"), text(b, "key"))), json!({"table": t, "key": k}))
        }))
        .route("/api/ai/status", get(|h: HeaderMap| guarded(h, |_| Ok(crate::ai::status()), Value::Null)))
        .route("/api/ai/configure", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, crate::ai::configure, b)))
        .route("/api/ai/forget", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, crate::ai::forget, b)))
        .route("/api/ai/models", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, crate::ai::models, b)))
        .route("/api/ai/chat", post(chat))
        .route("/api/ibm/status", get(|h: HeaderMap| guarded(h, |_| Ok(crate::ibm::status()), Value::Null)))
        .route("/api/ibm/connect", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, |b| crate::ibm::connect(text(b, "api_key"), text(b, "crn"), text(b, "region")), b)))
        .route("/api/ibm/disconnect", post(|h: HeaderMap| guarded(h, |_| Ok(crate::ibm::disconnect()), Value::Null)))
        .route("/api/ibm/devices", get(|h: HeaderMap| guarded(h, |_| crate::ibm::devices(), Value::Null)))
        .route("/api/ibm/prepare", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, |b| crate::ibm::prepare_with_ticket(text(b, "source"), &params(b), text(b, "backend"), b["estimator"] == true, b["fractional"] == true, b["anyway"] == true, text(b, "ticket"), rounds(b)), b)))
        .route("/api/ibm/jobs", get(|h: HeaderMap| guarded(h, |_| Ok(crate::ibm::jobs()), Value::Null)).post(|h: HeaderMap, Json(b): Json<Value>| {
            guarded(h, |b| crate::ibm::submit_with_ticket(text(b, "source"), &params(b), text(b, "backend"), b["shots"].as_u64().unwrap_or(0), b["max_seconds"].as_u64().unwrap_or(0), crate::ibm::Mitigation { twirling: b["mitigation"]["twirling"] == true, dd: b["mitigation"]["dd"] == true, trex: b["mitigation"]["trex"] == true, zne: b["mitigation"]["zne"] == true, fractional: b["mitigation"]["fractional"] == true }, text(b, "title"), b["local"] == true, text(b, "ticket"), text(b, "observables"), sweep(b), rounds(b)), b)
        }))
        .route("/api/ibm/progress", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, |b| Ok(crate::work::progress(text(b, "ticket"))), b)))
        .route("/api/ionq/progress", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, |b| Ok(crate::work::progress(text(b, "ticket"))), b)))
        .route("/api/ibm/stop", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, |b| crate::ibm::stop(text(b, "ticket")), b)))
        .route("/api/ibm/jobs/{id}", get(|h: HeaderMap, Path(id): Path<String>| guarded(h, |id| crate::ibm::refresh(text(id, "id")), json!({"id": id}))))
        .route("/api/ibm/jobs/{id}/cancel", post(|h: HeaderMap, Path(id): Path<String>| guarded(h, |id| crate::ibm::cancel(text(id, "id")), json!({"id": id}))))
        .route("/api/ibm/remote/{offset}", get(|h: HeaderMap, Path(offset): Path<u64>| guarded(h, |o| crate::ibm::remote_jobs(o.as_u64().unwrap_or(0)), json!(offset))))
        .route("/api/ibm/jobs/{id}/import", post(|h: HeaderMap, Path(id): Path<String>| guarded(h, |id| crate::ibm::import(text(id, "id")), json!({"id": id}))))
        .route("/api/ibm/jobs/{id}/outcomes", get(|h: HeaderMap, Path(id): Path<String>| guarded(h, |id| crate::ibm::outcomes(text(id, "id")), json!({"id": id}))))
        .route("/api/ibm/jobs/{id}/forget", post(|h: HeaderMap, Path(id): Path<String>| guarded(h, |id| Ok(crate::ibm::forget(text(id, "id"))), json!({"id": id}))))
        .route("/api/ionq/status", get(|h: HeaderMap| guarded(h, |_| Ok(crate::ionq::status()), Value::Null)))
        .route("/api/ionq/connect", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, |b| crate::ionq::connect(text(b, "api_key")), b)))
        .route("/api/ionq/disconnect", post(|h: HeaderMap| guarded(h, |_| Ok(crate::ionq::disconnect()), Value::Null)))
        .route("/api/ionq/devices", get(|h: HeaderMap| guarded(h, |_| crate::ionq::devices(), Value::Null)))
        .route("/api/ionq/prepare", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, |b| crate::ionq::prepare_with_ticket(text(b, "source"), &params(b), text(b, "backend"), b["anyway"] == true, text(b, "ticket"), rounds(b)), b)))
        .route("/api/ionq/jobs", get(|h: HeaderMap| guarded(h, |_| Ok(crate::ionq::jobs()), Value::Null)).post(|h: HeaderMap, Json(b): Json<Value>| {
            guarded(h, |b| {
                let accepted = b["accepted"]["value"].as_f64().map(|value| crate::ionq::Price { value, unit: text(&b["accepted"], "unit").into() });
                crate::ionq::submit_paid(text(b, "source"), &params(b), text(b, "backend"), b["shots"].as_u64().unwrap_or(0), text(b, "title"), b["local"] == true, text(b, "ticket"), rounds(b), &crate::ionq::Paid { accepted, debias: b["debias"] == true }, sweep(b))
            }, b)
        }))
        .route("/api/ionq/estimate", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, |b| {
            let n = |key: &str| b[key].as_u64().unwrap_or(0);
            crate::ionq::estimate(text(b, "backend"), n("qubits"), n("shots"), n("one_qubit_gates"), n("two_qubit_gates"), b["debias"] == true)
        }, b)))
        .route("/api/ionq/stop", post(|h: HeaderMap, Json(b): Json<Value>| guarded(h, |b| crate::ionq::stop(text(b, "ticket")), b)))
        .route("/api/ionq/jobs/{id}", get(|h: HeaderMap, Path(id): Path<String>| guarded(h, |id| crate::ionq::refresh(text(id, "id")), json!({"id": id}))))
        .route("/api/ionq/jobs/{id}/cancel", post(|h: HeaderMap, Path(id): Path<String>| guarded(h, |id| crate::ionq::cancel(text(id, "id")), json!({"id": id}))))
        .route("/api/ionq/jobs/{id}/outcomes", get(|h: HeaderMap, Path(id): Path<String>| guarded(h, |id| crate::ionq::outcomes(text(id, "id")), json!({"id": id}))))
        .route("/api/ionq/jobs/{id}/forget", post(|h: HeaderMap, Path(id): Path<String>| guarded(h, |id| Ok(crate::ionq::forget(text(id, "id"))), json!({"id": id}))))
        .layer(DefaultBodyLimit::max(16 << 20))
        .layer(from_fn(only_this_computer))
}

fn text<'a>(body: &'a Value, key: &str) -> &'a str {
    body[key].as_str().unwrap_or("")
}

/// `{"rounds": 8}`: how many times a `while` without a limit is written out for a device.
fn rounds(body: &Value) -> usize {
    body["rounds"].as_u64().unwrap_or(0) as usize
}

/// `{"sweep": {"name": "theta", "values": [0, 0.5, …]}}`, when the job sweeps a parameter.
fn sweep(body: &Value) -> Option<(String, Vec<f64>)> {
    let s = &body["sweep"];
    let name = s["name"].as_str()?.to_string();
    let values = s["values"].as_array()?.iter().map(|v| v.as_f64().unwrap_or(f64::NAN)).collect();
    Some((name, values))
}

fn params(body: &Value) -> Vec<(String, f64)> {
    body["params"].as_object().map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()?))).collect()).unwrap_or_default()
}

/// Wrapper of the IBM and storage routes: only pages of this server, blocking
/// work (HTTPS, disk) outside the reactor, and always `{ok, value | error}`.
async fn guarded(headers: HeaderMap, work: impl FnOnce(&Value) -> Result<Value, String> + Send + 'static, input: Value) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    let outcome = tokio::task::spawn_blocking(move || work(&input)).await.unwrap_or_else(|_| Err("Internal error in the server.".into()));
    Json(match outcome {
        Ok(value) => json!({"ok": true, "value": value}),
        Err(error) => json!({"ok": false, "error": error}),
    })
    .into_response()
}

/// One turn of the assistant, streamed as one JSON event per line. When the
/// browser goes away (Stop), the channel closes and the provider is hung up on.
async fn chat(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(64);
    tokio::task::spawn_blocking(move || crate::ai::chat(&body, &mut |event| tx.blocking_send(format!("{event}\n")).is_ok(), &|| tx.is_closed()));
    ([(header::CONTENT_TYPE, "application/x-ndjson"), (header::CACHE_CONTROL, "no-store")], axum::body::Body::from_stream(Lines(rx))).into_response()
}

/// A channel of text as the body of a response.
struct Lines(tokio::sync::mpsc::Receiver<String>);

impl futures_core::Stream for Lines {
    type Item = Result<String, std::convert::Infallible>;
    fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
        self.0.poll_recv(cx).map(|line| line.map(Ok))
    }
}

fn saved(outcome: Result<(), String>) -> Result<Value, String> {
    outcome.map(|()| Value::Null)
}

/// The IDE, with everything it remembers embedded in the page. Not a separate
/// request on purpose: the page starts with the right layout and projects,
/// and another website cannot read it (it could load a script).
async fn index() -> Response {
    let stored = tokio::task::spawn_blocking(|| crate::store::load(&config_dir())).await;
    let stored = stored.unwrap_or_else(|e| Err(e.to_string())).unwrap_or_else(|e| json!({"error": e}));
    // Inside <script> only `<` could end the element early.
    let page = INDEX_HTML.replacen("<!--STORE-->", &stored.to_string().replace('<', "\\u003c"), 1);
    // The theme the user picked is on the page from the first paint (no flash of the other one).
    let page = match stored["settings"]["theme"].as_str() {
        Some(theme @ ("light" | "dark")) => page.replacen("<html lang=\"en\">", &format!("<html lang=\"en\" data-theme=\"{theme}\">"), 1),
        _ => page,
    };
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], page).into_response()
}

fn asset(mime: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

async fn examples() -> Json<Value> {
    let list: Vec<Value> = crate::examples::all()
        .into_iter()
        .map(|e| json!({"id": e.id, "file": e.file, "title": e.title, "backend": e.backend, "noise": e.noise, "card": e.card, "summary": e.summary, "next": e.next, "devices": e.devices, "devices_why": e.devices_why, "source": e.source}))
        .collect();
    Json(json!(list))
}

/// Refuses any request that does not call this computer by its own name.
///
/// The server only listens on 127.0.0.1, but a website can point its own domain
/// there (DNS rebinding). For the browser that page and this server are then the
/// same origin, so it could read the stored projects. `Host` gives it away.
async fn only_this_computer(request: Request, next: Next) -> Response {
    if !local_host(request.headers()) {
        return (StatusCode::FORBIDDEN, "open the lab as http://localhost, not by another name").into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    // No other website may show the lab inside its own page and steer the clicks.
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    // The form of a program runs in an isolated frame: it cannot leave for another
    // address either, which would be a way to send out what it knows.
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("frame-src 'none'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

/// Is `Host` one of the names of this computer, with or without a port?
pub fn local_host(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else { return false };
    let name = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    ["localhost", "127.0.0.1", "[::1]"].iter().any(|own| name.eq_ignore_ascii_case(own))
}

/// Does the request come from a page served by this same server?
///
/// Browsers send `Origin` in every WebSocket handshake, and CORS does not
/// apply to WebSockets, so this check is the only barrier against (1) another
/// website open in the browser and (2) a program's `ui` panel, which runs in
/// an isolated iframe with an opaque origin (`Origin: null`): the panel can
/// only talk to the engine through the IDE's `postMessage` bridge.
/// Clients that are not browsers (tests, scripts) do not send `Origin`.
pub fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return true };
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")).is_some_and(|o| !host.is_empty() && o == host)
}

async fn upgrade(headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    ws.on_upgrade(socket)
}

/// Messages that may wait for a slow browser. When they are this many the
/// simulation waits too, instead of filling the memory.
const OUTGOING: usize = 256;
/// Commands that may wait while the simulator is busy. No page sends this many:
/// a client that does is disconnected.
const INCOMING: usize = 1024;

/// One OS thread per connection does the simulation; this async task only
/// carries messages both ways.
async fn socket(mut ws: WebSocket) {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::sync_channel::<String>(INCOMING);
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<Outgoing>(OUTGOING);
    let session = Session::new(out_tx);
    let gone = std::sync::Arc::clone(&session.gone);
    std::thread::Builder::new()
        .name("qr2-session".into())
        .spawn(move || session.run(cmd_rx))
        .expect("could not create the session thread");
    loop {
        tokio::select! {
            incoming = ws.recv() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    if cmd_tx.try_send(text.to_string()).is_err() {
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
    gone.store(true, std::sync::atomic::Ordering::Relaxed);
    // Dropping `cmd_tx` ends the session thread and frees the state vector.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_names_of_this_computer_are_served() {
        let ask = |host: &str| local_host(&HeaderMap::from_iter([(header::HOST, HeaderValue::from_str(host).unwrap())]));
        for own in ["localhost", "localhost:9000", "LOCALHOST:9000", "127.0.0.1:9000", "[::1]:9000", "[::1]"] {
            assert!(ask(own), "{own}");
        }
        for other in ["evil.example", "evil.example:9000", "localhost.evil.example:9000", "127.0.0.1.evil.example", "localhost:9000.evil.example", "localhost:", ""] {
            assert!(!ask(other), "{other}");
        }
        assert!(!local_host(&HeaderMap::new()));
    }
}
