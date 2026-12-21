//! Rutas HTTP y puente WebSocket ↔ hilo de sesión.

use crate::session::{Outgoing, Session};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

// Assets embebidos: el binario es autosuficiente (sin Node, sin bundler).
const INDEX_HTML: &str = include_str!("../../../static/index.html");
const STYLE_CSS: &str = include_str!("../../../static/style.css");
const LAYOUT_JS: &str = include_str!("../../../static/layout.js");
const APP_JS: &str = include_str!("../../../static/app.js");

pub fn router() -> Router {
    Router::new()
        .route("/", get(|| async { asset("text/html; charset=utf-8", INDEX_HTML) }))
        .route("/style.css", get(|| async { asset("text/css; charset=utf-8", STYLE_CSS) }))
        .route("/layout.js", get(|| async { asset("text/javascript; charset=utf-8", LAYOUT_JS) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", APP_JS) }))
        .route("/api/examples", get(examples))
        .route("/api/system", get(|| async { Json(crate::system::info()) }))
        .route("/ws", get(upgrade))
}

fn asset(mime: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

async fn examples() -> Json<Value> {
    let list: Vec<Value> = crate::examples::all()
        .into_iter()
        .map(|e| json!({"id": e.id, "file": e.file, "title": e.title, "backend": e.backend, "noise": e.noise, "card": e.card, "source": e.source}))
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
