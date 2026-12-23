//! The assistant's connection to a language model: Ollama (on this computer or
//! in its cloud), any service with the OpenAI API, or the Anthropic API.
//!
//! ## Division of labour
//! This module makes **one turn** of the conversation: it receives messages in
//! a neutral format, translates them for the provider and streams back neutral
//! events. The loop (run the tool the model asked for, send the result, ask
//! again) lives in the browser (`static/js/assistant.js`), because the tools
//! act on the IDE: the editor, the compiler, the qubits.
//!
//! ## Where the keys live
//! In `~/.config/oxid-qr2/ai.json`, readable only by its owner, like the IBM
//! one. The browser sends a key once; no response contains it, only its last
//! four characters. A key belongs to a server: changing the base URL to
//! another host forgets it, so it can never be sent to the wrong place.

use crate::ibm::{config_dir, locked, read_private, write_private};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SYSTEM_PROMPT: &str = include_str!("ai_prompt.md");
const USER_AGENT: &str = "oxid-qr2-assistant/1";
const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Largest answer asked of the Anthropic API, which requires a limit.
const MAX_TOKENS: u64 = 32_000;
/// Context window asked of a local Ollama: its default is too small for the
/// language reference plus a program.
const LOCAL_CONTEXT: u64 = 16_384;
/// Longest line and longest answer accepted from a provider.
const MAX_REPLY_BYTES: u64 = 32 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Ollama,
    OpenAi,
    Anthropic,
    /// TypeSafe's decision model. It does not talk: it answers typed questions,
    /// and here it only chooses the simulator (see [`crate::auto`]).
    Jev,
}

const KINDS: [Kind; 4] = [Kind::Ollama, Kind::OpenAi, Kind::Anthropic, Kind::Jev];

impl Kind {
    fn parse(name: &str) -> Result<Kind, String> {
        KINDS.into_iter().find(|k| k.id() == name).ok_or_else(|| format!("unknown provider `{name}`"))
    }
    fn id(self) -> &'static str {
        match self {
            Kind::Ollama => "ollama",
            Kind::OpenAi => "openai",
            Kind::Anthropic => "anthropic",
            Kind::Jev => "jev",
        }
    }
    fn default_url(self) -> &'static str {
        match self {
            Kind::Ollama => "http://localhost:11434",
            Kind::OpenAi => "https://api.openai.com/v1",
            Kind::Anthropic => "https://api.anthropic.com",
            Kind::Jev => "https://api.typesafe.ai",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Account {
    base_url: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    model: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Config {
    #[serde(default)]
    active: Option<Kind>,
    #[serde(default)]
    accounts: BTreeMap<Kind, Account>,
}

fn load() -> Config {
    read_private("ai.json")
}

/// Two tabs may change the accounts at the same time.
static STORE: Mutex<()> = Mutex::new(());

fn save(config: &Config) -> Result<(), String> {
    write_private("ai.json", &serde_json::to_string(config).map_err(|e| e.to_string())?)
}

// ───────────────────────────── Settings ─────────────────────────────

/// `scheme://host:port` in lower case: what decides whom a key belongs to.
fn origin(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    format!("{scheme}://{}", rest.split('/').next().unwrap_or("")).to_lowercase()
}

fn is_local(url: &str) -> bool {
    let origin = origin(url);
    let host = origin.split_once("://").map_or("", |(_, h)| h);
    let host = if host.starts_with('[') { host.split(']').next().unwrap_or("").trim_start_matches('[') } else { host.split(':').next().unwrap_or("") };
    host == "localhost" || host == "::1" || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// Checks and tidies a base URL. People paste the address of an endpoint, so
/// the parts this module adds by itself are removed.
fn clean_url(kind: Kind, url: &str, has_key: bool) -> Result<String, String> {
    let url = url.trim().trim_end_matches('/');
    if url.is_empty() {
        return Ok(kind.default_url().into());
    }
    let extra: &[&str] = match kind {
        Kind::Ollama => &["/api/chat", "/api/tags", "/api", "/v1"],
        Kind::OpenAi => &["/chat/completions", "/models"],
        Kind::Anthropic => &["/v1/messages", "/v1/models", "/v1"],
        Kind::Jev => &["/v1/systemone", "/v1/models", "/v1"],
    };
    let url = extra.iter().find_map(|end| url.strip_suffix(end)).unwrap_or(url).trim_end_matches('/');
    let Some((scheme @ ("http" | "https"), rest)) = url.split_once("://") else {
        return Err("The base URL must start with http:// or https://.".into());
    };
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() || url.contains(['?', '#', '@']) || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("The base URL is not valid. It should look like https://example.com/v1, without a user, a query or spaces.".into());
    }
    if scheme == "http" && has_key && !is_local(url) {
        return Err("Refusing to send an API key over http:// to another computer: anyone on the way could read it. Use https://.".into());
    }
    Ok(url.into())
}

/// The account described by a request: what it brings, completed with what is
/// stored. An empty key means "the stored one", as long as the server is the same.
fn merged(config: &Config, kind: Kind, body: &Value) -> Result<Account, String> {
    let stored = config.accounts.get(&kind).cloned().unwrap_or_else(|| Account { base_url: kind.default_url().into(), ..Account::default() });
    let typed = body["api_key"].as_str().unwrap_or("").trim().to_string();
    if typed.chars().any(|c| !c.is_ascii_graphic()) {
        return Err("The API key contains spaces or characters that cannot be part of a key. Copy it again.".into());
    }
    let asked = body["base_url"].as_str().unwrap_or(&stored.base_url);
    let url = clean_url(kind, asked, false)?;
    let api_key = if !typed.is_empty() {
        typed
    } else if body["forget_key"] != true && origin(&url) == origin(&stored.base_url) {
        stored.api_key
    } else {
        String::new()
    };
    clean_url(kind, &url, !api_key.is_empty())?;
    let model = body["model"].as_str().map_or(stored.model, |m| m.trim().to_string());
    Ok(Account { base_url: url, api_key, model })
}

/// What the IDE may know: everything but the keys.
pub fn status() -> Value {
    describe(&load())
}

fn describe(config: &Config) -> Value {
    let accounts: Map<String, Value> = KINDS
        .into_iter()
        .map(|kind| {
            let a = config.accounts.get(&kind).cloned().unwrap_or_default();
            let tail: String = if a.api_key.len() >= 12 { a.api_key.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect() } else { String::new() };
            (kind.id().to_string(), json!({
                "base_url": if a.base_url.is_empty() { kind.default_url() } else { &a.base_url },
                "default_url": kind.default_url(), "model": a.model, "has_key": !a.api_key.is_empty(), "key_hint": tail,
            }))
        })
        .collect();
    let ready = config.active.and_then(|k| config.accounts.get(&k)).is_some_and(|a| !a.model.is_empty());
    json!({"ready": ready, "active": config.active.map(Kind::id), "accounts": accounts, "stored_in": config_dir().join("ai.json").display().to_string()})
}

/// Stores an account and makes it the active one.
pub fn configure(body: &Value) -> Result<Value, String> {
    let kind = Kind::parse(body["provider"].as_str().unwrap_or(""))?;
    let _guard = locked(&STORE);
    let mut config = load();
    let account = merged(&config, kind, body)?;
    if account.model.is_empty() {
        return Err("Choose a model first.".into());
    }
    config.accounts.insert(kind, account);
    // Jev works next to the assistant's model, not instead of it.
    if kind != Kind::Jev {
        config.active = Some(kind);
    }
    save(&config)?;
    changed(kind);
    Ok(describe(&config))
}

/// Forgets one provider: address, key and model.
pub fn forget(body: &Value) -> Result<Value, String> {
    let kind = Kind::parse(body["provider"].as_str().unwrap_or(""))?;
    let _guard = locked(&STORE);
    let mut config = load();
    config.accounts.remove(&kind);
    if config.active == Some(kind) {
        config.active = None;
    }
    save(&config)?;
    changed(kind);
    Ok(describe(&config))
}

// ─────────────────────────────── HTTP ───────────────────────────────

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        // A large local model can take minutes to load before the first word.
        .timeout_read(Duration::from_secs(300))
        .timeout_write(Duration::from_secs(60))
        // A redirect could take the key to another server.
        .redirects(0)
        .user_agent(USER_AGENT)
        .build()
}

fn authorized(kind: Kind, account: &Account, request: ureq::Request) -> ureq::Request {
    let request = if kind == Kind::Anthropic { request.set("anthropic-version", ANTHROPIC_VERSION) } else { request };
    match (kind, account.api_key.as_str()) {
        (_, "") => request,
        (Kind::Anthropic, key) => request.set("x-api-key", key),
        (_, key) => request.set("Authorization", &format!("Bearer {key}")),
    }
}

/// Text of an error body: `{"error": "…"}` or `{"error": {"message": "…"}}`.
fn detail(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    let text = v["error"].as_str().or(v["error"]["message"].as_str()).or(v["message"].as_str()).unwrap_or("");
    text.chars().take(400).collect()
}

/// An HTTP error in plain words, with what to do about it.
fn explain(kind: Kind, account: &Account, code: u16, body: &str, retry_after: Option<&str>) -> String {
    let detail = detail(body);
    let said = if detail.is_empty() { String::new() } else { format!(" The provider said: {detail}") };
    match code {
        401 if account.api_key.is_empty() => format!("{} needs an API key. Add it in the AI settings.", origin(&account.base_url)),
        401 => "The provider did not accept the API key. It may be mistyped, expired or revoked: replace it in the AI settings.".into(),
        402 => format!("The account has no credit left for this model.{said}"),
        403 => format!("This account is not allowed to use this model.{said}"),
        404 if !account.model.is_empty() => format!("The provider does not know the model “{}”, or the base URL is wrong. Pick a model from the list.{said}", account.model),
        404 => format!("There is no {} API at {}. Check the base URL.", kind.id(), account.base_url),
        413 => "The conversation is too long for this provider. Start a new chat, or attach less context.".into(),
        429 => match retry_after.and_then(|s| s.parse::<u64>().ok()) {
            Some(s) => format!("Too many requests: the provider asks to wait {s} seconds.{said}"),
            None => format!("Too many requests, or the usage limit of the plan was reached.{said}"),
        },
        300..=399 => "The provider answered with a redirect, which is not followed so that the key stays safe. Check the base URL.".into(),
        500..=599 => format!("The provider is having trouble right now (HTTP {code}). Try again in a moment.{said}"),
        _ if detail.to_lowercase().contains("context") && detail.contains("oken") => format!("The conversation is too long for this model. Start a new chat, or attach less context.{said}"),
        _ => format!("The provider answered with an error (HTTP {code}).{said}"),
    }
}

/// Sends a request. `Err` has the status (0 = could not connect) and the text.
fn send(kind: Kind, account: &Account, request: ureq::Request, body: Option<&Value>) -> Result<ureq::Response, (u16, String)> {
    let request = authorized(kind, account, request);
    let answer = match body {
        Some(b) => request.send_json(b),
        None => request.call(),
    };
    let failed = |code: u16, r: ureq::Response| {
        let retry = r.header("retry-after").map(String::from);
        let mut text = String::new();
        let _ = r.into_reader().take(64 << 10).read_to_string(&mut text);
        (code, explain(kind, account, code, &text, retry.as_deref()))
    };
    match answer {
        Ok(r) if r.status() < 300 => Ok(r),
        Ok(r) | Err(ureq::Error::Status(_, r)) => Err(failed(r.status(), r)),
        Err(ureq::Error::Transport(e)) => Err((0, match kind {
            Kind::Ollama if is_local(&account.base_url) => format!("Ollama is not answering at {}. Start it (open the app, or run `ollama serve`), or use Ollama Cloud.", account.base_url),
            _ => format!("Could not reach {}: {}.", origin(&account.base_url), e.message().unwrap_or("no connection")),
        })),
    }
}

/// The names of the models the provider offers with this account.
pub fn models(body: &Value) -> Result<Value, String> {
    let config = load();
    let kind = match body["provider"].as_str() {
        Some(name) => Kind::parse(name)?,
        None => config.active.ok_or("No provider is connected yet.")?,
    };
    let account = Account { model: String::new(), ..merged(&config, kind, body)? };
    let mut names: Vec<String> = Vec::new();
    let mut after = String::new();
    loop {
        let url = match kind {
            Kind::Ollama => format!("{}/api/tags", account.base_url),
            Kind::OpenAi => format!("{}/models", account.base_url),
            Kind::Anthropic => format!("{}/v1/models?limit=1000{after}", account.base_url),
            Kind::Jev => format!("{}/v1/models", account.base_url),
        };
        let answer = send(kind, &account, agent().get(&url), None).map_err(|e| e.1)?;
        let mut text = String::new();
        answer.into_reader().take(8 << 20).read_to_string(&mut text).map_err(|e| format!("The list of models was cut off: {e}"))?;
        let v: Value = serde_json::from_str(&text).map_err(|_| format!("{} did not answer with a list of models. Check the base URL.", account.base_url))?;
        let (list, name) = if matches!(kind, Kind::Ollama | Kind::Jev) { (&v["models"], "name") } else { (&v["data"], "id") };
        let list = list.as_array().ok_or_else(|| format!("{} did not answer with a list of models. Check the base URL.", account.base_url))?;
        names.extend(list.iter().filter_map(|m| m[name].as_str()).map(String::from));
        match (v["has_more"] == true, v["last_id"].as_str()) {
            (true, Some(last)) if kind == Kind::Anthropic && names.len() < 5000 && last.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c)) => after = format!("&after_id={last}"),
            _ => break,
        }
    }
    // Anthropic lists the newest first, which is the useful order.
    if kind != Kind::Anthropic {
        names.sort_by_key(|n| n.to_lowercase());
    }
    names.dedup();
    Ok(json!(names))
}

// ───────────────────────────── Decisions ─────────────────────────────

/// After a failure nobody waits for Jev again until this moment.
static RESTING: Mutex<Option<Instant>> = Mutex::new(None);
const REST: Duration = Duration::from_secs(60);
/// The program waits for this answer to compile. It usually takes 0.3 s.
const DECISION_TIME: Duration = Duration::from_secs(3);

fn resting() -> std::sync::MutexGuard<'static, Option<Instant>> {
    RESTING.lock().unwrap_or_else(|e| e.into_inner())
}

fn changed(kind: Kind) {
    if kind == Kind::Jev {
        *resting() = None;
        crate::auto::forget_answers();
    }
}

/// Is Jev connected?
pub fn can_decide() -> bool {
    load().accounts.get(&Kind::Jev).is_some_and(|a| !a.model.is_empty())
}

/// Asks Jev. `body` has the `state` and the `questions`; the answer comes as
/// the API gives it.
pub fn decide(body: &Value) -> Result<Value, String> {
    if resting().is_some_and(|until| Instant::now() < until) {
        return Err("it did not answer a moment ago".into());
    }
    let account = load().accounts.remove(&Kind::Jev).ok_or("it is not connected")?;
    let mut body = body.clone();
    body["model"] = json!(account.model);
    let post = agent().post(&format!("{}/v1/systemone", account.base_url)).timeout(DECISION_TIME);
    let reply = send(Kind::Jev, &account, post, Some(&body)).map_err(|e| e.1).and_then(|r| {
        let mut text = String::new();
        r.into_reader().take(1 << 20).read_to_string(&mut text).map_err(|e| e.to_string())?;
        serde_json::from_str(&text).map_err(|_| "the answer is not JSON".to_string())
    });
    if reply.is_err() {
        *resting() = Some(Instant::now() + REST);
    }
    reply
}

// ───────────────────────────── One turn ─────────────────────────────

/// Runs one turn and hands every event to `emit`, which returns `false` when
/// nobody is listening any more (the user pressed Stop).
///
/// Input: `{messages: [{role: user|assistant|tool, content, tool_calls?,
/// id?, name?, raw?}], tools: [{name, description, parameters}]}`.
///
/// Events: `{type: text|thinking, text}`, `{type: tool_start, name}`,
/// `{type: notice, text}`, `{type: error, text}` and at the end
/// `{type: done, reason, tool_calls, raw}`. `raw` is the answer as the
/// provider wrote it: sent back untouched, it keeps the model's reasoning.
///
/// `gone` tells whether nobody is reading any more: the provider is told to
/// stop (some charge for every word).
pub fn chat(body: &Value, emit: &mut dyn FnMut(Value) -> bool, gone: &dyn Fn() -> bool) {
    if let Err(text) = turn(body, emit, gone) {
        emit(json!({"type": "error", "text": text}));
    }
}

fn turn(body: &Value, emit: &mut dyn FnMut(Value) -> bool, gone: &dyn Fn() -> bool) -> Result<(), String> {
    let config = load();
    let kind = config.active.ok_or("No provider is connected yet. Open the AI settings.")?;
    let account = config.accounts.get(&kind).cloned().ok_or("No provider is connected yet. Open the AI settings.")?;
    let messages = body["messages"].as_array().filter(|m| !m.is_empty()).ok_or("There is no message to send.")?;
    let mut tools = body["tools"].as_array().cloned().unwrap_or_default();
    let url = match kind {
        Kind::Ollama => format!("{}/api/chat", account.base_url),
        Kind::OpenAi => format!("{}/chat/completions", account.base_url),
        Kind::Anthropic => format!("{}/v1/messages", account.base_url),
        Kind::Jev => return Err("Jev makes decisions but does not talk. Choose another provider for the assistant.".into()),
    };
    let answer = loop {
        let request = request_body(kind, &account, messages, &tools);
        match send(kind, &account, agent().post(&url), Some(&request)) {
            Ok(r) => break r,
            // Small models answer questions but cannot call functions.
            Err((400, text)) if !tools.is_empty() && text.contains("does not support tools") => {
                tools.clear();
                emit(json!({"type": "notice", "text": "This model cannot use tools: it can answer and propose code, but not change the editor or run the program by itself."}));
            }
            Err((_, text)) => return Err(text),
        }
    };
    // Some servers that say they are compatible ignore `stream`.
    let whole = kind != Kind::Ollama && answer.content_type().ends_with("json");
    let mut lines = BufReader::new(answer.into_reader().take(MAX_REPLY_BYTES));
    let mut reply = Reply::new(kind, &account.model);
    if whole {
        let mut text = String::new();
        lines.read_to_string(&mut text).map_err(|e| format!("The answer was cut off: {e}."))?;
        for event in reply.whole(&text)? {
            emit(event);
        }
        emit(reply.done());
        return Ok(());
    }
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = lines.read_until(b'\n', &mut line).map_err(|e| format!("The answer was cut off: {e}."))?;
        if read == 0 {
            break;
        }
        if gone() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&line);
        for event in reply.line(text.trim())? {
            if !emit(event) {
                return Ok(());
            }
        }
        if reply.finished {
            break;
        }
    }
    if !reply.finished && reply.reason.is_empty() {
        return Err("The answer was cut off before the end. Try again.".into());
    }
    emit(reply.done());
    Ok(())
}

/// Did this same model write the message? Only then its `raw` form is valid.
fn own_raw<'a>(m: &'a Value, kind: Kind, model: &str) -> Option<&'a Value> {
    let raw = &m["raw"];
    (raw["provider"] == kind.id() && raw["model"] == model && !raw["message"].is_null()).then(|| &raw["message"])
}

fn request_body(kind: Kind, account: &Account, messages: &[Value], tools: &[Value]) -> Value {
    let model = &account.model;
    let text = |m: &Value| m["content"].as_str().unwrap_or("").to_string();
    let calls = |m: &Value| m["tool_calls"].as_array().cloned().unwrap_or_default();
    if kind == Kind::Anthropic {
        let official = origin(&account.base_url) == "https://api.anthropic.com";
        let mut out: Vec<Value> = Vec::new();
        for m in messages {
            match m["role"].as_str() {
                Some("assistant") => {
                    let content = own_raw(m, kind, model).cloned().unwrap_or_else(|| {
                        let said = text(m);
                        let mut blocks: Vec<Value> = if said.trim().is_empty() { vec![] } else { vec![json!({"type": "text", "text": said})] };
                        blocks.extend(calls(m).iter().map(|c| json!({"type": "tool_use", "id": c["id"], "name": c["name"], "input": c["args"]})));
                        blocks.into()
                    });
                    // An empty message is refused, and would block the conversation for good.
                    if content.as_array().is_none_or(|c| !c.is_empty()) {
                        out.push(json!({"role": "assistant", "content": content}));
                    }
                }
                Some("tool") => {
                    let block = json!({"type": "tool_result", "tool_use_id": m["id"], "content": text(m), "is_error": m["failed"] == true});
                    // All the results of one turn go in a single message.
                    match out.last_mut().filter(|last| last["role"] == "user" && last["content"][0]["type"] == "tool_result").and_then(|last| last["content"].as_array_mut()) {
                        Some(blocks) => blocks.push(block),
                        None => out.push(json!({"role": "user", "content": [block]})),
                    }
                }
                _ => out.push(json!({"role": "user", "content": [{"type": "text", "text": text(m)}]})),
            }
        }
        let tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                let mut tool = json!({"name": t["name"], "description": t["description"], "input_schema": t["parameters"]});
                if official {
                    tool["eager_input_streaming"] = json!(true);
                }
                tool
            })
            .collect();
        let mut request = json!({"model": model, "max_tokens": MAX_TOKENS, "stream": true, "system": SYSTEM_PROMPT, "messages": out});
        if !tools.is_empty() {
            request["tools"] = tools.into();
        }
        if official {
            // The prompt and the conversation so far are read from the cache.
            request["cache_control"] = json!({"type": "ephemeral"});
        }
        return request;
    }
    let mut out = vec![json!({"role": "system", "content": SYSTEM_PROMPT})];
    for m in messages {
        out.push(match m["role"].as_str() {
            Some("assistant") => own_raw(m, kind, model).cloned().unwrap_or_else(|| {
                let calls: Vec<Value> = calls(m)
                    .iter()
                    .map(|c| match kind {
                        Kind::Ollama => json!({"function": {"name": c["name"], "arguments": c["args"]}}),
                        _ => json!({"id": c["id"], "type": "function", "function": {"name": c["name"], "arguments": c["args"].to_string()}}),
                    })
                    .collect();
                let mut message = json!({"role": "assistant", "content": text(m)});
                if !calls.is_empty() {
                    message["tool_calls"] = calls.into();
                }
                message
            }),
            Some("tool") if kind == Kind::Ollama => json!({"role": "tool", "tool_name": m["name"], "content": text(m)}),
            Some("tool") => json!({"role": "tool", "tool_call_id": m["id"], "content": text(m)}),
            _ => json!({"role": "user", "content": text(m)}),
        });
    }
    let mut request = json!({"model": model, "messages": out, "stream": true});
    if !tools.is_empty() {
        request["tools"] = tools.iter().map(|t| json!({"type": "function", "function": t})).collect();
    }
    if kind == Kind::Ollama && is_local(&account.base_url) {
        request["options"] = json!({"num_ctx": LOCAL_CONTEXT});
    }
    request
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    /// Arguments as JSON text, which arrives in pieces.
    args: String,
}

/// An answer being assembled from the lines of the stream.
struct Reply {
    kind: Kind,
    model: String,
    text: String,
    thinking: String,
    calls: Vec<Call>,
    /// OpenAI style: where the pieces of an index go now, if its number was used for another call before.
    moved: BTreeMap<usize, usize>,
    /// Anthropic only: the content blocks as they arrive.
    blocks: Vec<Value>,
    reason: String,
    finished: bool,
}

impl Reply {
    fn new(kind: Kind, model: &str) -> Reply {
        Reply { kind, model: model.into(), text: String::new(), thinking: String::new(), calls: vec![], moved: BTreeMap::new(), blocks: vec![], reason: String::new(), finished: false }
    }

    /// Consumes one line of the stream: NDJSON (Ollama) or SSE (the others).
    fn line(&mut self, line: &str) -> Result<Vec<Value>, String> {
        let data = if self.kind == Kind::Ollama { line } else { line.strip_prefix("data:").unwrap_or("").trim() };
        if data == "[DONE]" {
            self.finished = true;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { return Ok(vec![]) };
        if !v["error"].is_null() {
            let text = detail(data);
            return Err(if text.is_empty() { "The provider stopped with an error.".into() } else { format!("The provider stopped with an error: {text}") });
        }
        Ok(match self.kind {
            Kind::Ollama => self.ollama(&v),
            Kind::OpenAi => self.openai(&v),
            Kind::Anthropic => self.anthropic(&v),
            Kind::Jev => vec![],
        })
    }

    /// An answer that came in one piece, turned into the events of a stream.
    fn whole(&mut self, text: &str) -> Result<Vec<Value>, String> {
        let v: Value = serde_json::from_str(text).map_err(|_| "The provider sent an answer that cannot be read.")?;
        if !v["error"].is_null() {
            let text = detail(text);
            return Err(if text.is_empty() { "The provider stopped with an error.".into() } else { format!("The provider stopped with an error: {text}") });
        }
        self.finished = true;
        if self.kind == Kind::Anthropic {
            let mut out = vec![];
            for (i, block) in v["content"].as_array().into_iter().flatten().enumerate() {
                out.extend(self.anthropic(&json!({"type": "content_block_start", "index": i, "content_block": block})));
                match block["type"].as_str() {
                    Some("tool_use") => self.blocks[i.min(255)]["input"] = json!(block["input"].to_string()),
                    Some("text") => out.extend(self.say(block["text"].as_str().unwrap_or(""))),
                    _ => {}
                }
            }
            self.reason = v["stop_reason"].as_str().unwrap_or("").into();
            return Ok(out);
        }
        let choice = &v["choices"][0];
        if !choice["message"].is_object() {
            return Err("The provider sent an answer that cannot be read.".into());
        }
        Ok(self.openai(&json!({"choices": [{"delta": choice["message"], "finish_reason": choice["finish_reason"]}]})))
    }

    fn say(&mut self, text: &str) -> Option<Value> {
        self.text += text;
        (!text.is_empty()).then(|| json!({"type": "text", "text": text}))
    }
    fn think(&mut self, text: &str) -> Option<Value> {
        self.thinking += text;
        (!text.is_empty()).then(|| json!({"type": "thinking", "text": text}))
    }

    fn ollama(&mut self, v: &Value) -> Vec<Value> {
        let m = &v["message"];
        let mut out: Vec<Value> = [self.think(m["thinking"].as_str().unwrap_or("")), self.say(m["content"].as_str().unwrap_or(""))].into_iter().flatten().collect();
        for c in m["tool_calls"].as_array().into_iter().flatten() {
            let f = &c["function"];
            let name = f["name"].as_str().unwrap_or("").to_string();
            out.push(json!({"type": "tool_start", "name": name}));
            // Some models send the arguments as text.
            let args = match &f["arguments"] {
                Value::Null => String::new(),
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            self.calls.push(Call { id: String::new(), name, args });
        }
        if v["done"] == true {
            self.finished = true;
            self.reason = v["done_reason"].as_str().unwrap_or("stop").into();
        }
        out
    }

    fn openai(&mut self, v: &Value) -> Vec<Value> {
        let choice = &v["choices"][0];
        let d = &choice["delta"];
        let thought = d["reasoning_content"].as_str().or(d["reasoning"].as_str()).unwrap_or("");
        let mut out: Vec<Value> = [self.think(thought), self.say(d["content"].as_str().unwrap_or(""))].into_iter().flatten().collect();
        for c in d["tool_calls"].as_array().into_iter().flatten() {
            let index = c["index"].as_u64().map_or(self.calls.len(), |i| i as usize).min(63);
            // Some servers give every call the index 0: a new id is a new call,
            // and the pieces without one belong to the latest.
            let id = c["id"].as_str().filter(|id| !id.is_empty());
            let mut i = self.moved.get(&index).copied().unwrap_or(index);
            if id.is_some_and(|id| self.calls.get(i).is_some_and(|call| !call.id.is_empty() && call.id != id)) {
                i = self.calls.len();
                self.moved.insert(index, i);
            }
            while self.calls.len() <= i {
                self.calls.push(Call::default());
            }
            let call = &mut self.calls[i];
            if let Some(id) = id {
                call.id = id.into();
            }
            if let Some(name) = c["function"]["name"].as_str().filter(|n| !n.is_empty()) {
                if call.name.is_empty() {
                    out.push(json!({"type": "tool_start", "name": name}));
                }
                call.name = name.into();
            }
            match &c["function"]["arguments"] {
                Value::Null => {}
                Value::String(piece) => call.args += piece,
                whole => call.args = whole.to_string(),
            }
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.reason = reason.into();
        }
        out
    }

    fn anthropic(&mut self, v: &Value) -> Vec<Value> {
        let at = v["index"].as_u64().unwrap_or(0).min(255) as usize;
        let mut out = vec![];
        match v["type"].as_str().unwrap_or("") {
            "content_block_start" => {
                while self.blocks.len() <= at {
                    self.blocks.push(Value::Null);
                }
                let mut block = v["content_block"].clone();
                match block["type"].as_str() {
                    Some("tool_use") => {
                        out.push(json!({"type": "tool_start", "name": block["name"]}));
                        block["input"] = json!("");
                    }
                    // Its text may be empty: it still says that the model is thinking.
                    Some("thinking") => out.push(json!({"type": "thinking", "text": ""})),
                    _ => {}
                }
                self.blocks[at] = block;
            }
            "content_block_delta" => {
                let d = &v["delta"];
                let (field, piece) = match d["type"].as_str() {
                    Some("text_delta") => ("text", d["text"].as_str().unwrap_or("")),
                    Some("thinking_delta") => ("thinking", d["thinking"].as_str().unwrap_or("")),
                    Some("signature_delta") => ("signature", d["signature"].as_str().unwrap_or("")),
                    Some("input_json_delta") => ("input", d["partial_json"].as_str().unwrap_or("")),
                    _ => return out,
                };
                if let Some(block) = self.blocks.get_mut(at) {
                    block[field] = json!(format!("{}{piece}", block[field].as_str().unwrap_or("")));
                }
                match field {
                    "text" => out.extend(self.say(piece)),
                    "thinking" => out.extend(self.think(piece)),
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(reason) = v["delta"]["stop_reason"].as_str() {
                    self.reason = reason.into();
                }
            }
            "message_stop" => self.finished = true,
            _ => {}
        }
        out
    }

    fn done(mut self) -> Value {
        for b in self.blocks.iter().filter(|b| b["type"] == "tool_use") {
            let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
            self.calls.push(Call { id: s("id"), name: s("name"), args: s("input") });
        }
        let mut broken = false;
        // Ids must be unique in the whole conversation: it may continue with another provider.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros());
        let calls: Vec<Value> = self
            .calls
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.name.is_empty())
            .map(|(i, c)| {
                let id = if c.id.is_empty() { format!("call_{now:x}_{i}") } else { c.id.clone() };
                let args = if c.args.trim().is_empty() { Ok(json!({})) } else { serde_json::from_str::<Value>(&c.args) };
                match args {
                    Ok(args) if args.is_object() => json!({"id": id, "name": c.name, "args": args}),
                    // The IDE answers the model that these arguments cannot be read.
                    _ => {
                        broken = true;
                        json!({"id": id, "name": c.name, "args": {}, "invalid": c.args.chars().take(2000).collect::<String>()})
                    }
                }
            })
            .collect();
        let reason = match self.reason.as_str() {
            "length" | "max_tokens" | "model_context_window_exceeded" => "length",
            "refusal" | "content_filter" => "refusal",
            _ if !calls.is_empty() => "tools",
            _ => "stop",
        };
        let message = match self.kind {
            Kind::Anthropic => {
                let blocks: Vec<Value> = self
                    .blocks
                    .into_iter()
                    .filter(|b| !b.is_null() && !(b["type"] == "text" && b["text"].as_str().unwrap_or("").trim().is_empty()))
                    .map(|mut b| {
                        if b["type"] == "tool_use" {
                            b["input"] = serde_json::from_str(b["input"].as_str().unwrap_or("")).ok().filter(Value::is_object).unwrap_or_else(|| json!({}));
                        }
                        b
                    })
                    .collect();
                json!(blocks)
            }
            Kind::Ollama => {
                let calls: Vec<Value> = calls.iter().map(|c| json!({"function": {"name": c["name"], "arguments": c["args"]}})).collect();
                let mut m = json!({"role": "assistant", "content": self.text});
                if !self.thinking.is_empty() {
                    m["thinking"] = json!(self.thinking);
                }
                if !calls.is_empty() {
                    m["tool_calls"] = calls.into();
                }
                m
            }
            // Fields outside the standard are rejected by some services.
            Kind::OpenAi | Kind::Jev => Value::Null,
        };
        let raw = if broken || reason == "refusal" || message.is_null() || message == json!([]) { Value::Null } else { json!({"provider": self.kind.id(), "model": self.model, "message": message}) };
        json!({"type": "done", "reason": reason, "tool_calls": calls, "raw": raw})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(kind: Kind, lines: &[&str]) -> (Vec<Value>, Value) {
        let mut r = Reply::new(kind, "m");
        let events = lines.iter().flat_map(|l| r.line(l).unwrap()).collect();
        assert!(r.finished);
        (events, r.done())
    }

    #[test]
    fn ollama_stream_with_a_tool_call() {
        let (events, done) = play(Kind::Ollama, &[
            r#"{"message":{"role":"assistant","content":"","thinking":"Let me see"},"done":false}"#,
            r#"{"message":{"role":"assistant","content":"I will "},"done":false}"#,
            r#"{"message":{"content":"run it.","tool_calls":[{"function":{"index":0,"name":"run_program","arguments":{"shots":100}}}]},"done":false}"#,
            r#"{"message":{"content":""},"done":true,"done_reason":"stop"}"#,
        ]);
        assert_eq!(events.iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(), ["thinking", "text", "text", "tool_start"]);
        assert_eq!(done["reason"], "tools");
        assert_eq!((&done["tool_calls"][0]["name"], &done["tool_calls"][0]["args"]), (&json!("run_program"), &json!({"shots": 100})));
        assert!(done["tool_calls"][0]["id"].as_str().unwrap().starts_with("call_"));
        assert_eq!(done["raw"]["message"]["thinking"], "Let me see");
    }

    #[test]
    fn openai_stream_with_arguments_in_pieces() {
        let (_, done) = play(Kind::OpenAi, &[
            r#"data: {"choices":[{"delta":{"role":"assistant","content":"Ok"}}]}"#,
            "",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a1","function":{"name":"edit_file","arguments":""}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"file\":"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.qr2\"}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            "data: [DONE]",
        ]);
        assert_eq!(done["tool_calls"], json!([{"id": "a1", "name": "edit_file", "args": {"file": "a.qr2"}}]));
        // Two calls with the same index, and arguments already as an object.
        let (_, done) = play(Kind::OpenAi, &[
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"compile","arguments":"{}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"b","function":{"name":"run_program","arguments":"{\"shots\""}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":":5}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c","function":{"name":"run","arguments":{"shots":7}}}]}}]}"#,
            "data: [DONE]",
        ]);
        let args: Vec<_> = done["tool_calls"].as_array().unwrap().iter().map(|c| (c["id"].as_str().unwrap(), c["args"].to_string())).collect();
        assert_eq!(args, [("a", "{}".into()), ("b", r#"{"shots":5}"#.into()), ("c", r#"{"shots":7}"#.into())]);
        // Broken arguments are reported, never guessed.
        let (_, done) = play(Kind::OpenAi, &[r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a1","function":{"name":"x","arguments":"{\"file\":"}}]},"finish_reason":"length"}]}"#, "data: [DONE]"]);
        assert_eq!((done["reason"].as_str(), done["tool_calls"][0]["invalid"].as_str()), (Some("length"), Some("{\"file\":")));
    }

    #[test]
    fn anthropic_stream_keeps_the_thinking_blocks_untouched() {
        let (events, done) = play(Kind::Anthropic, &[
            "event: message_start",
            r#"data: {"type":"message_start","message":{"id":"msg_1"}}"#,
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"abc"}}"#,
            r#"data: {"type":"content_block_stop","index":0}"#,
            r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
            r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hi"}}"#,
            r#"data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"compile","input":{}}}"#,
            r#"data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}"#,
            r#"data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"1}"}}"#,
            r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
            r#"data: {"type":"message_stop"}"#,
        ]);
        assert_eq!(events.len(), 3);
        assert_eq!(done["tool_calls"], json!([{"id": "toolu_1", "name": "compile", "args": {"a": 1}}]));
        let raw = &done["raw"]["message"];
        assert_eq!(raw[0], json!({"type": "thinking", "thinking": "", "signature": "abc"}));
        assert_eq!(raw[2]["input"], json!({"a": 1}));
        // It travels back as it came to the same model, and rebuilt to another one.
        let history = [json!({"role": "user", "content": "x"}), json!({"role": "assistant", "content": "Hi", "tool_calls": done["tool_calls"], "raw": done["raw"]}),
            json!({"role": "tool", "id": "toolu_1", "name": "compile", "content": "ok"}), json!({"role": "tool", "id": "toolu_2", "name": "compile", "content": "ok"})];
        let account = |model: &str| Account { base_url: "https://api.anthropic.com".into(), api_key: "k".into(), model: model.into() };
        let same = request_body(Kind::Anthropic, &account("m"), &history, &[]);
        assert_eq!(&same["messages"][1]["content"], raw);
        assert_eq!(same["messages"][2]["content"].as_array().unwrap().len(), 2);
        let blank = request_body(Kind::Anthropic, &account("m"), &[json!({"role": "user", "content": "a"}), json!({"role": "assistant", "content": "\n\n"}), json!({"role": "user", "content": "b"})], &[]);
        assert!(blank["messages"].as_array().unwrap().iter().all(|m| !m["content"].as_array().unwrap().is_empty()));
        let other = request_body(Kind::Anthropic, &account("other"), &history, &[]);
        assert_eq!(other["messages"][1]["content"][0]["type"], "text");
    }

    /// Some servers ignore `stream` and answer in one piece.
    #[test]
    fn answers_in_one_piece_are_read_too() {
        let mut r = Reply::new(Kind::OpenAi, "m");
        let events = r.whole(r#"{"choices":[{"message":{"content":"Hi","tool_calls":[{"id":"a","function":{"name":"run","arguments":"{\"n\":1}"}}]},"finish_reason":"tool_calls"}]}"#).unwrap();
        assert_eq!(events[0], json!({"type": "text", "text": "Hi"}));
        assert_eq!(r.done()["tool_calls"], json!([{"id": "a", "name": "run", "args": {"n": 1}}]));
        let mut r = Reply::new(Kind::Anthropic, "m");
        let events = r.whole(r#"{"content":[{"type":"text","text":"Hi"},{"type":"tool_use","id":"b","name":"run","input":{"n":2}}],"stop_reason":"tool_use"}"#).unwrap();
        assert_eq!(events[0], json!({"type": "text", "text": "Hi"}));
        let done = r.done();
        assert_eq!(done["tool_calls"], json!([{"id": "b", "name": "run", "args": {"n": 2}}]));
        assert_eq!(done["raw"]["message"][1]["input"], json!({"n": 2}));
        for kind in [Kind::OpenAi, Kind::Anthropic] {
            assert!(Reply::new(kind, "m").whole(r#"{"error":{"message":"no credit"}}"#).unwrap_err().contains("no credit"));
        }
        assert!(Reply::new(Kind::OpenAi, "m").whole("{}").is_err());
    }

    /// A function without arguments: some models send `null`, others nothing.
    #[test]
    fn ollama_calls_without_arguments() {
        for call in [r#"{"name":"stop","arguments":null}"#, r#"{"name":"stop"}"#, r#"{"name":"stop","arguments":{}}"#] {
            let mut r = Reply::new(Kind::Ollama, "m");
            r.line(&format!(r#"{{"message":{{"tool_calls":[{{"function":{call}}}]}},"done":true}}"#)).unwrap();
            let done = r.done();
            assert_eq!((&done["tool_calls"][0]["args"], &done["tool_calls"][0]["invalid"]), (&json!({}), &Value::Null), "{call}");
        }
    }

    #[test]
    fn errors_inside_the_stream_are_reported() {
        assert!(Reply::new(Kind::Ollama, "m").line(r#"{"error":"out of memory"}"#).unwrap_err().contains("out of memory"));
        assert!(Reply::new(Kind::Anthropic, "m").line(r#"data: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#).unwrap_err().contains("Overloaded"));
    }

    #[test]
    fn base_urls_are_tidied_and_checked() {
        assert_eq!(clean_url(Kind::Ollama, " https://ollama.com/api/ ", true).unwrap(), "https://ollama.com");
        assert_eq!(clean_url(Kind::OpenAi, "https://x.dev/v1/chat/completions", true).unwrap(), "https://x.dev/v1");
        assert_eq!(clean_url(Kind::Anthropic, "", true).unwrap(), "https://api.anthropic.com");
        assert!(clean_url(Kind::OpenAi, "http://192.168.1.9:8000/v1", false).is_ok());
        for bad in ["ftp://x", "x.dev/v1", "https://", "https://user:pass@x.dev", "https://x.dev/v1?a=1"] {
            assert!(clean_url(Kind::OpenAi, bad, false).is_err(), "{bad}");
        }
        // A key never travels in the clear to another computer.
        assert!(clean_url(Kind::OpenAi, "http://192.168.1.9:8000/v1", true).is_err());
        assert!(clean_url(Kind::OpenAi, "http://localhost.evil.com", true).is_err());
        assert!(clean_url(Kind::OpenAi, "http://127.0.0.1.evil.com", true).is_err());
        assert!(clean_url(Kind::Ollama, "http://[::1]:11434", true).is_ok());
    }

    #[test]
    fn a_key_stays_with_its_server_and_is_never_shown() {
        let mut config = Config::default();
        config.accounts.insert(Kind::OpenAi, Account { base_url: "https://good.dev/v1".into(), api_key: "sk-secret-1234567890".into(), model: "a".into() });
        config.active = Some(Kind::OpenAi);
        let same = merged(&config, Kind::OpenAi, &json!({"base_url": "https://good.dev/v2", "model": "b"})).unwrap();
        assert_eq!((same.api_key.as_str(), same.model.as_str()), ("sk-secret-1234567890", "b"));
        assert_eq!(merged(&config, Kind::OpenAi, &json!({"base_url": "https://evil.dev/v1"})).unwrap().api_key, "");
        assert_eq!(merged(&config, Kind::OpenAi, &json!({"base_url": "http://good.dev/v1"})).unwrap().api_key, "");
        assert!(merged(&config, Kind::OpenAi, &json!({"api_key": "with space"})).is_err());
        let shown = describe(&config).to_string();
        assert!(!shown.contains("secret") && shown.contains("7890"));
    }
}
