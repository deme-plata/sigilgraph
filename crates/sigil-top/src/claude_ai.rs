//! Claude (Anthropic) as the [A]I tab's model — sigil-top 10.8.4, 2026-12-04 (Viktor: "do the anthropic claude key in
//! flux moe if possible so one can paste the api key from ant and continue to work").
//!
//! * `claude key` in the AI tab opens a masked box: paste the key (Claude Console → API keys), Enter saves it owner-only
//!   at `<home>/.flux/sigil-ai-anthropic.key` and checks it against Anthropic's model list (free: no tokens are used).
//!   `claude forget` removes it, `claude` shows the status. `ANTHROPIC_API_KEY` in the environment wins over the file.
//! * `model claude` (= claude-opus-5-5), `model claude-sonnet-5-5`, `model claude-haiku-5-5` choose it like any model.
//! * A turn runs through [`chat_agent_claude`]: the same SIGIL wallet tools, scopes, confirmations, payment-proposal
//!   check and SIGIL Veil gate as the local loop (`ai_tools::chat_agent_at`). Claude runs OFF this device, so by default
//!   it gets the network tools only (`SIGIL_AI_REMOTE_SCOPES=wallet,payments` grants more), identifiers are
//!   pseudonymised, Tor is used when present (`SIGIL_AI_REQUIRE_TOR=1` refuses without it), and every step is ledgered.
//! * Wire: raw HTTPS `POST /v1/messages` (Rust has no official Anthropic SDK), `anthropic-version: 2026-10-21`, streamed
//!   SSE, adaptive thinking (always on for Opus 5.5; depth set with `output_config.effort`), server-side refusal fallback
//!   opted in where the model supports it. Within one answer the assistant's blocks go back EXACTLY as received
//!   (thinking blocks carry a signature, and the API checks that history is only ever appended to); across turns the
//!   history is the same text pairs every model gets.

use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;
use serde_json::{json, Value};

use crate::ai_tools::{action_summary, granted_scopes, is_action, is_known_tool, proposal_matches_user, run_read, scope_label, scope_of, tool_defs_for};
use crate::console_glyphs::sa;
use crate::flux_moe::{self, AiRoute, StreamEv};
use crate::heroes::card_block;
use crate::tabs_ui::dim;
use crate::App;
use crate::{C_BG, C_NEON_GOLD, C_NEON_GREEN};

pub(crate) const DEFAULT_MODEL: &str = "claude-opus-5-5";
pub(crate) const MODELS: &[(&str, &str)] = &[
    ("claude-opus-5-5", "Claude Opus 5.5 · $4 / $20 per million tokens in / out"),
    ("claude-sonnet-5-5", "Claude Sonnet 5.5 · $2 / $10"),
    ("claude-haiku-5-5", "Claude Haiku 5.5 · $0.10 / $0.50"),
];
const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const MAX_TOKENS: u64 = 64_000;
const EFFORT: &str = "medium";

// ── which models ─────────────────────────────────────────────────────────────────────────

pub(crate) fn is_claude_model(tag: &str) -> bool {
    let t = tag.trim().to_ascii_lowercase();
    t == "claude" || t.starts_with("claude-")
}

/// `claude` → Opus 5.5; `claude-opus` / `claude-sonnet` / `claude-haiku` → the 5.5 of that line; anything else as typed.
pub(crate) fn resolve_alias(tag: &str) -> String {
    match tag.trim().to_ascii_lowercase().as_str() {
        "claude" | "claude-opus" => DEFAULT_MODEL.into(),
        "claude-sonnet" => "claude-sonnet-5-5".into(),
        "claude-haiku" => "claude-haiku-5-5".into(),
        other => other.to_string(),
    }
}

/// Server-side refusal fallback ("default" routing) exists for Opus/Sonnet 5.5 and Fable; Haiku 5.5 has none.
fn wants_fallback(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    m.starts_with("claude-opus-5-5") || m.starts_with("claude-sonnet-5-5") || m.starts_with("claude-fable")
}

fn api_base() -> String {
    std::env::var("SIGIL_CLAUDE_API_BASE").ok().filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "https://api.anthropic.com".into()).trim_end_matches('/').to_string()
}

/// How a request to Anthropic travels: through Tor when one answers (or `SIGIL_AI_PROXY`), refused when
/// `SIGIL_AI_REQUIRE_TOR=1` and there is none, else direct (Anthropic then sees this machine's IP).
pub(crate) fn route() -> AiRoute {
    let require = matches!(std::env::var("SIGIL_AI_REQUIRE_TOR").as_deref(), Ok("1") | Ok("true") | Ok("yes"));
    match flux_moe::ai_proxy() {
        Ok(p) => flux_moe::decide_ai_route(false, p, require, "api.anthropic.com"),
        Err(e) => AiRoute::Refuse(format!("🕶 Not sent: {e}")),
    }
}

// ── the key ──────────────────────────────────────────────────────────────────────────────

pub(crate) fn key_path_in(home: &str) -> String { format!("{home}/.flux/sigil-ai-anthropic.key") }

/// A pasted Anthropic API key: `sk-ant-…`, no whitespace inside, a sane length.
pub(crate) fn looks_like_key(k: &str) -> bool {
    let k = k.trim();
    k.starts_with("sk-ant-") && (24..=300).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_graphic())
}

pub(crate) fn load_key_in(home: &str) -> Option<String> {
    let t = std::fs::read_to_string(key_path_in(home)).ok()?;
    let t = t.trim();
    looks_like_key(t).then(|| t.to_string())
}

/// The key to use and where it came from: `ANTHROPIC_API_KEY` first, then the saved file.
pub(crate) fn key() -> Option<(String, &'static str)> {
    if let Ok(v) = std::env::var("ANTHROPIC_API_KEY") {
        if looks_like_key(&v) { return Some((v.trim().to_string(), "ANTHROPIC_API_KEY")); }
    }
    load_key_in(&crate::flux_home()).map(|k| (k, "saved on this computer"))
}

/// Save the key owner-only: written beside, then renamed into place.
pub(crate) fn save_key_in(home: &str, k: &str) -> Result<(), String> {
    let k = k.trim();
    if !looks_like_key(k) { return Err("that does not look like an Anthropic API key (it starts with sk-ant-)".into()); }
    let p = key_path_in(home);
    if let Some(dir) = std::path::Path::new(&p).parent() { let _ = std::fs::create_dir_all(dir); }
    let tmp = format!("{p}.tmp");
    let _ = std::fs::remove_file(&tmp);
    #[cfg(unix)]
    let f = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)
    };
    #[cfg(not(unix))]
    let f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp);
    let mut f = f.map_err(|e| format!("could not write {tmp}: {e}"))?;
    use std::io::Write;
    f.write_all(k.as_bytes()).map_err(|e| format!("could not write {tmp}: {e}"))?;
    drop(f);
    std::fs::rename(&tmp, &p).map_err(|e| format!("could not save {p}: {e}"))
}

pub(crate) fn forget_key_in(home: &str) -> Result<bool, String> {
    let p = key_path_in(home);
    match std::fs::remove_file(&p) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("could not remove {p}: {e}")),
    }
}

/// `sk-ant-…wxyz`: enough to recognise a key, never enough to use it.
pub(crate) fn mask(k: &str) -> String {
    let k = k.trim();
    let tail: String = k.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("sk-ant-…{tail}")
}

/// Ask Anthropic whether the key works: the models list costs no tokens.
pub(crate) fn verify_key(k: &str) -> Result<(), String> {
    let r = route();
    if let AiRoute::Refuse(m) = &r { return Err(m.clone()); }
    let http = flux_moe::chat_client(&r)?;
    let resp = http.get(format!("{}/v1/models?limit=1", api_base()))
        .header("x-api-key", k.trim()).header("anthropic-version", API_VERSION)
        .send().map_err(|e| format!("could not reach Anthropic: {e}"))?;
    let status = resp.status().as_u16();
    if status == 200 { return Ok(()); }
    let body = resp.text().unwrap_or_default();
    Err(friendly_error(status, &body))
}

fn friendly_error(status: u16, body: &str) -> String {
    let msg = serde_json::from_str::<Value>(body).ok()
        .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(str::to_string))
        .unwrap_or_else(|| body.chars().take(200).collect());
    match status {
        401 => "Anthropic refused the key (401). Paste a new one with `claude key`.".into(),
        403 => format!("Anthropic says this key may not do that (403): {msg}"),
        429 => format!("Anthropic is rate-limiting this key right now (429): {msg}"),
        529 => "Anthropic is overloaded right now (529). Try again in a moment.".into(),
        s => format!("Anthropic answered {s}: {msg}"),
    }
}

// ── tools: the same SIGIL tools, in Anthropic's shape ───────────────────────────────────

/// ollama/OpenAI `{type:function, function:{name, description, parameters}}` → Anthropic `{name, description,
/// input_schema}`. Streamed requests stream tool inputs as they are written (`eager_input_streaming`), so every input
/// is parsed strictly and checked against its schema before a tool runs ([`check_input`]).
pub(crate) fn claude_tools(tools: &Value) -> Value {
    Value::Array(tools.as_array().map(|a| a.iter().filter_map(|t| {
        let f = t.get("function")?;
        Some(json!({
            "name": f.get("name")?.clone(),
            "description": f.get("description").cloned().unwrap_or(json!("")),
            "input_schema": f.get("parameters").cloned().unwrap_or(json!({"type": "object", "properties": {}})),
            "eager_input_streaming": true,
        }))
    }).collect()).unwrap_or_default())
}

/// The input is an object, has every required field, and each present field has the declared JSON type.
pub(crate) fn check_input(input: &Value, schema: &Value) -> Result<(), String> {
    let obj = input.as_object().ok_or("the input is not a JSON object")?;
    for r in schema.get("required").and_then(|r| r.as_array()).into_iter().flatten() {
        if let Some(name) = r.as_str() {
            if !obj.contains_key(name) { return Err(format!("missing required field `{name}`")); }
        }
    }
    if let Some(props) = schema.get("properties").and_then(|p| p.as_object()) {
        for (k, v) in obj {
            let Some(want) = props.get(k).and_then(|p| p.get("type")).and_then(|t| t.as_str()) else { continue };
            let ok = match want {
                "string" => v.is_string(),
                "number" => v.is_number(),
                "integer" => v.is_i64() || v.is_u64(),
                "boolean" => v.is_boolean(),
                "object" => v.is_object(),
                "array" => v.is_array(),
                _ => true,
            };
            if !ok { return Err(format!("field `{k}` should be a {want}")); }
        }
    }
    Ok(())
}

// ── reading the stream ──────────────────────────────────────────────────────────────────

/// What a streamed answer shows while it arrives.
#[derive(Debug, PartialEq)]
pub(crate) enum Piece { Text(String), Thinking(String) }

/// One streamed assistant turn, assembled from SSE events into the exact blocks the API sent.
#[derive(Default, Debug)]
pub(crate) struct Turn {
    blocks: Vec<Option<Value>>,
    partial: HashMap<usize, String>,
    /// tool_use id → the raw input text that did not parse (answered with an INVALID_JSON error, never run)
    pub(crate) invalid: HashMap<String, String>,
    pub(crate) stop_reason: Option<String>,
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) model: Option<String>,
    pub(crate) error: Option<String>,
}

impl Turn {
    pub(crate) fn feed(&mut self, ev: &Value) -> Vec<Piece> {
        let mut out = Vec::new();
        let idx = ev.get("index").and_then(|i| i.as_u64()).map(|i| i as usize);
        match ev.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "message_start" => {
                self.model = ev.pointer("/message/model").and_then(|m| m.as_str()).map(str::to_string);
                self.input_tokens = ev.pointer("/message/usage/input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
            }
            "content_block_start" => {
                if let (Some(i), Some(b)) = (idx, ev.get("content_block")) {
                    let mut b = b.clone();
                    if b.get("type").and_then(|t| t.as_str()) == Some("tool_use") {
                        b["input"] = json!({});
                        self.partial.insert(i, String::new());
                    }
                    if let Some(t) = b.get("text").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) { out.push(Piece::Text(t.to_string())); }
                    if self.blocks.len() <= i { self.blocks.resize(i + 1, None); }
                    self.blocks[i] = Some(b);
                }
            }
            "content_block_delta" => {
                let (Some(i), Some(d)) = (idx, ev.get("delta")) else { return out };
                let Some(Some(b)) = self.blocks.get_mut(i) else { return out };
                let s = |k: &str| d.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                match d.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                    "text_delta" => {
                        let t = s("text");
                        let cur = b.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        b["text"] = json!(cur + &t);
                        if !t.is_empty() { out.push(Piece::Text(t)); }
                    }
                    "thinking_delta" => {
                        let t = s("thinking");
                        let cur = b.get("thinking").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        b["thinking"] = json!(cur + &t);
                        if !t.is_empty() { out.push(Piece::Thinking(t)); }
                    }
                    "signature_delta" => {
                        let cur = b.get("signature").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        b["signature"] = json!(cur + &s("signature"));
                    }
                    "input_json_delta" => { self.partial.entry(i).or_default().push_str(&s("partial_json")); }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let (Some(i), Some(raw)) = (idx, idx.and_then(|i| self.partial.remove(&i))) {
                    if let Some(Some(b)) = self.blocks.get_mut(i) {
                        let parsed = if raw.trim().is_empty() { Ok(json!({})) } else { serde_json::from_str::<Value>(&raw) };
                        match parsed {
                            Ok(v) if v.is_object() => b["input"] = v,
                            _ => {
                                let id = b.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                self.invalid.insert(id, raw);
                            }
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(r) = ev.pointer("/delta/stop_reason").and_then(|r| r.as_str()) { self.stop_reason = Some(r.to_string()); }
                if let Some(n) = ev.pointer("/usage/output_tokens").and_then(|v| v.as_u64()) { self.output_tokens = n; }
            }
            "error" => {
                self.error = Some(ev.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("stream error").to_string());
            }
            _ => {}
        }
        out
    }

    pub(crate) fn blocks(&self) -> Vec<Value> { self.blocks.iter().flatten().cloned().collect() }

    pub(crate) fn tool_uses(&self) -> Vec<Value> {
        self.blocks().into_iter().filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_use")).collect()
    }
}

/// One `data: {...}` line of the SSE stream as JSON (event names are repeated inside the data).
pub(crate) fn sse_data(line: &str) -> Option<Value> {
    let d = line.strip_prefix("data:")?.trim();
    if d.is_empty() { return None; }
    serde_json::from_str(d).ok()
}

/// The assistant turn as it must go back. After a refusal fallback the API's rule is: blocks BEFORE the last
/// `fallback` block that belong to the declined model (thinking, redacted thinking, tool use, anything unknown) are
/// left out, text blocks stay, and the `fallback` block stays exactly where it was. Without a fallback: unchanged.
pub(crate) fn echo_blocks(blocks: &[Value]) -> Vec<Value> {
    let kind = |b: &Value| b.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string();
    let last_fb = blocks.iter().rposition(|b| kind(b) == "fallback");
    blocks.iter().enumerate().filter(|(i, b)| match last_fb {
        Some(f) if *i < f => matches!(kind(b).as_str(), "text" | "fallback"),
        _ => true,
    }).map(|(_, b)| b.clone()).collect()
}

/// ollama-style text messages → Anthropic messages: leading assistant turns dropped, same-role neighbours merged.
fn to_claude_messages(msgs: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for m in msgs {
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("");
        if role != "user" && role != "assistant" { continue; }
        let text = m.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
        if text.is_empty() || (out.is_empty() && role == "assistant") { continue; }
        match out.last_mut() {
            Some(last) if last["role"] == role => {
                let prev = last["content"].as_str().unwrap_or("").to_string();
                last["content"] = json!(format!("{prev}\n\n{text}"));
            }
            _ => out.push(json!({"role": role, "content": text})),
        }
    }
    out
}

// ── the turn ─────────────────────────────────────────────────────────────────────────────

/// The AI tab's turn on Claude: key, route, Veil and rewriter decided here; [`chat_agent_claude_at`] does the work.
pub(crate) fn chat_agent_claude(model: &str, history: &[(String, String)], user: &str, extra_system: &str,
                                base: &str, tx: &Sender<StreamEv>) {
    let Some((k, _)) = key() else {
        let _ = tx.send(StreamEv::Whole("No Anthropic key on this computer yet. Type `claude key` and paste it (Claude Console → API keys). \
            It is saved owner-only and never shown again.".into()));
        return;
    };
    let mode = flux_moe::rewrite_mode();
    let rewriter = if mode == flux_moe::RewriteMode::Off { None } else { flux_moe::find_rewriter() };
    chat_agent_claude_at(&resolve_alias(model), history, user, extra_system, base, &api_base(), &k, &route(),
                         Some(&flux_moe::veil_ledger_path()), rewriter.as_ref(), mode, tx);
}

/// [`chat_agent_claude`] with every outside input injected (testable against a stand-in server).
#[allow(clippy::too_many_arguments)]
pub(crate) fn chat_agent_claude_at(model: &str, history: &[(String, String)], user: &str, extra_system: &str,
                                   base: &str, api: &str, key: &str, route: &AiRoute, ledger: Option<&std::path::Path>,
                                   rewriter: Option<&flux_moe::Rewriter>, mode: flux_moe::RewriteMode, tx: &Sender<StreamEv>) {
    use std::io::BufRead;
    if let AiRoute::Refuse(msg) = route { let _ = tx.send(StreamEv::Whole(msg.clone())); return; }
    // aiSigned-20261217: with "signed models only" on, a model at Anthropic is not on SIGIL's signed list either.
    if let Err(why) = crate::ai_guard::check_model(model) { let _ = tx.send(StreamEv::Whole(why)); return; }
    let started = Instant::now();
    let history_owned = flux_moe::conversation_only(history);
    let history = history_owned.as_slice();
    let mut user_texts: Vec<String> = history.iter().filter(|(r, _)| r == "user").map(|(_, c)| c.clone()).collect();
    user_texts.push(user.to_string());
    // aiMcp-20261205: the same plain list of granted tools (off-device scopes) as the local model gets.
    let system = format!("{}{}{}{}", flux_moe::system_prompt(), extra_system, crate::ai_tools::TOOLS_SYSTEM,
        crate::ai_tools::tools_menu(&granted_scopes(true, std::env::var("SIGIL_AI_REMOTE_SCOPES").ok().as_deref())));
    // Veil L4: one de-identified question, rewritten on this device, when a local rewriter exists (same rule as every
    // off-device model). `SIGIL_AI_REWRITE=off` sends the conversation instead, identifiers still hidden.
    let rewritten = if mode != flux_moe::RewriteMode::Off { rewriter.and_then(|rw| flux_moe::rewrite_with(rw, history, user)) } else { None };
    if mode == flux_moe::RewriteMode::Require && rewritten.is_none() {
        let _ = tx.send(StreamEv::Whole("🕶 Not sent: SIGIL_AI_REWRITE=require and no on-device model could rewrite the question.".into()));
        return;
    }
    let mut msgs = vec![json!({"role": "system", "content": system})];
    match &rewritten {
        Some(q) => {
            let _ = tx.send(StreamEv::ToolRan(format!("🕶 rewritten on this device before it left — Claude is asked only: {q}")));
            msgs.push(json!({"role": "user", "content": q}));
        }
        None => {
            for (role, content) in history { msgs.push(json!({"role": role, "content": content})); }
            msgs.push(json!({"role": "user", "content": user}));
        }
    }
    let dest = format!("{}{}", flux_moe::route_label(api, route), if rewritten.is_some() { " [rewritten on-device]" } else { "" });
    let mut veil = match flux_moe::veil_outbound(&mut msgs, &dest, ledger) {
        Ok(m) => m,
        Err(e) => { let _ = tx.send(StreamEv::Whole(e)); return; }
    };
    let system_text = msgs.first().and_then(|m| m.get("content")).and_then(|c| c.as_str()).unwrap_or("").to_string();
    let mut messages = to_claude_messages(&msgs[1..]);
    let http = match flux_moe::chat_client(route) { Ok(c) => c, Err(e) => { let _ = tx.send(StreamEv::Whole(e)); return; } };
    let granted = granted_scopes(true, std::env::var("SIGIL_AI_REMOTE_SCOPES").ok().as_deref());
    let ollama_tools = tool_defs_for(&granted);
    let schemas: HashMap<String, Value> = ollama_tools.as_array().into_iter().flatten().filter_map(|t| {
        let f = t.get("function")?;
        Some((f.get("name")?.as_str()?.to_string(), f.get("parameters").cloned().unwrap_or(json!({}))))
    }).collect();
    let tools = claude_tools(&ollama_tools);
    let fallback = wants_fallback(model);
    for _step in 0..crate::ai_tools::MAX_STEPS {
        let mut body = json!({"model": model, "max_tokens": MAX_TOKENS, "stream": true, "system": system_text,
                              "messages": messages, "tools": tools, "output_config": {"effort": EFFORT}});
        if fallback { body["fallbacks"] = json!("default"); }
        let mut req = http.post(format!("{api}/v1/messages"))
            .header("x-api-key", key).header("anthropic-version", API_VERSION).header("content-type", "application/json");
        if fallback { req = req.header("anthropic-beta", FALLBACK_BETA); }
        let resp = match req.json(&body).send() {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => { let s = r.status().as_u16(); let b = r.text().unwrap_or_default(); let _ = tx.send(StreamEv::Whole(format!("⚠ {}", friendly_error(s, &b)))); return; }
            Err(e) => { let _ = tx.send(StreamEv::Whole(format!("⚠ could not reach Anthropic: {e}"))); return; }
        };
        let mut turn = Turn::default();
        let mut screen = sigil_veil::StreamRehydrator::new();
        for line in std::io::BufReader::new(resp).lines() {
            let Ok(line) = line else { break };
            let Some(ev) = sse_data(&line) else { continue };
            for p in turn.feed(&ev) {
                let sent = match p {
                    Piece::Text(t) => { let shown = screen.push(&t, &veil); shown.is_empty() || tx.send(StreamEv::Token(shown)).is_ok() }
                    Piece::Thinking(t) => tx.send(StreamEv::Thinking(sigil_veil::rehydrate(&t, &veil))).is_ok(),
                };
                if !sent { return; }
            }
            if ev.get("type").and_then(|t| t.as_str()) == Some("message_stop") { break; }
        }
        let tail = screen.finish(&veil);
        if !tail.is_empty() && tx.send(StreamEv::Token(tail)).is_err() { return; }
        if let Some(e) = turn.error.take() { let _ = tx.send(StreamEv::Whole(format!("⚠ Claude stopped: {e}"))); return; }
        let stop = turn.stop_reason.clone().unwrap_or_default();
        let done = |reason: &str| StreamEv::Done { eval_count: turn.output_tokens, eval_ns: started.elapsed().as_nanos() as u64,
                                                    prompt_count: turn.input_tokens, reason: reason.to_string() };
        if stop == "refusal" {
            let _ = tx.send(StreamEv::Token("\n\n⚠ Claude declined this request; nothing was run.".into()));
            let _ = tx.send(done("refusal"));
            return;
        }
        let uses = turn.tool_uses();
        if uses.is_empty() || stop != "tool_use" {
            if stop == "max_tokens" { let _ = tx.send(StreamEv::Token("\n\n⚠ the answer reached its length limit.".into())); }
            let _ = tx.send(done(if stop.is_empty() { "end_turn" } else { &stop }));
            return;
        }
        messages.push(json!({"role": "assistant", "content": echo_blocks(&turn.blocks())}));
        let mut results: Vec<Value> = Vec::new();
        let mut findings: Vec<(sigil_veil::Kind, String)> = Vec::new();
        let mut confirm: Option<StreamEv> = None;
        for (n, u) in uses.iter().enumerate() {
            let id = u.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let name = u.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            // every tool_use must be answered, so each refusal below is an error result, never silence
            let err = |why: String| json!({"type": "tool_result", "tool_use_id": id, "is_error": true, "content": why});
            if n >= crate::ai_tools::MAX_CALLS_PER_STEP { results.push(err(format!("not run: at most {} tools per step", crate::ai_tools::MAX_CALLS_PER_STEP))); continue; }
            if let Some(raw) = turn.invalid.get(&id) {
                if tx.send(StreamEv::ToolRan(format!("🔒 {name}: the tool input was not valid JSON — not run"))).is_err() { return; }
                results.push(err(json!({"INVALID_JSON": raw}).to_string()));
                continue;
            }
            if !is_known_tool(&name) {
                if tx.send(StreamEv::ToolRan("🔒 Claude asked for a tool that does not exist — refused".into())).is_err() { return; }
                results.push(err("no such tool; use only the tools you were given".into()));
                continue;
            }
            if !granted.contains(&scope_of(&name)) {
                let why = format!("not permitted: the '{}' scope is not granted to a model off this device", scope_label(scope_of(&name)));
                if tx.send(StreamEv::ToolRan(format!("🔒 {name} refused — {why}"))).is_err() { return; }
                results.push(err(why));
                continue;
            }
            let mut args = u.get("input").cloned().unwrap_or(json!({}));
            if let Err(why) = check_input(&args, schemas.get(&name).unwrap_or(&json!({}))) {
                if tx.send(StreamEv::ToolRan(format!("🔒 {name}: {why} — not run"))).is_err() { return; }
                results.push(err(format!("invalid input: {why}")));
                continue;
            }
            flux_moe::rehydrate_json(&mut args, &veil);   // the tool acts on the REAL address, never "[QNK_1]"
            if is_action(&name) {
                confirm = Some(StreamEv::Confirm { summary: action_summary(&name), name, args });
                break;
            }
            if name == "sigil_propose_private_send" {
                let to = args.get("to").and_then(|t| t.as_str()).unwrap_or("").to_string();
                let amt = args.get("amount").and_then(|a| a.as_f64().or_else(|| a.as_str().and_then(|s| s.trim().replace(',', ".").parse().ok()))).unwrap_or(0.0);
                if let Err(why) = proposal_matches_user(&to, amt, &user_texts) {
                    if tx.send(StreamEv::ToolRan(format!("🔒 payment proposal refused — {why}"))).is_err() { return; }
                    results.push(err(why));
                    continue;
                }
            }
            let (result, receipt) = run_read(&name, &args, base);
            if tx.send(StreamEv::ToolRan(receipt)).is_err() { return; }
            let mut s = result.to_string();
            if s.len() > 2000 { let mut end = 2000; while !s.is_char_boundary(end) { end -= 1; } s.truncate(end); }
            let (hidden, f) = sigil_veil::pseudonymize(&s, &mut veil);
            findings.extend(f);
            results.push(json!({"type": "tool_result", "tool_use_id": id, "content": hidden}));
        }
        if let Some(c) = confirm { let _ = tx.send(c); return; }
        messages.push(json!({"role": "user", "content": results}));
        flux_moe::veil_ledger_step(&messages, &dest, &findings, ledger);
    }
    let _ = tx.send(StreamEv::Whole("⚠ stopped after 4 tool steps without a final answer — ask more narrowly.".into()));
}

// ── commands in the AI tab ───────────────────────────────────────────────────────────────

#[derive(Debug, PartialEq)]
pub(crate) enum Cmd { Status, Key, Forget }

/// `claude` / `claude key` / `claude forget`. Narrow on purpose: this box is also where questions are typed.
pub(crate) fn parse_command(s: &str) -> Option<Cmd> {
    let mut w = s.trim().trim_start_matches('/').split_whitespace();
    if !w.next()?.eq_ignore_ascii_case("claude") { return None; }
    let second = w.next().map(|x| x.to_ascii_lowercase());
    if w.next().is_some() { return None; }
    match second.as_deref() {
        None | Some("status") => Some(Cmd::Status),
        Some("key") | Some("login") | Some("paste") => Some(Cmd::Key),
        Some("forget") | Some("logout") | Some("remove") => Some(Cmd::Forget),
        _ => None,
    }
}

pub(crate) fn status_text(model_in_use: Option<&str>) -> String {
    let key_line = match key() {
        Some((k, src)) => format!("key: {} ({src})", mask(&k)),
        None => "key: none yet — type `claude key` and paste one (Claude Console → API keys)".into(),
    };
    let route_line = match route() {
        AiRoute::Proxied(p) => format!("route: through Tor ({p})"),
        AiRoute::Direct => "route: direct (Anthropic sees this computer's IP; start Tor to hide it)".into(),
        AiRoute::Refuse(m) => format!("route: {m}"),
        AiRoute::Local => "route: local".into(),
    };
    let scopes = granted_scopes(true, std::env::var("SIGIL_AI_REMOTE_SCOPES").ok().as_deref())
        .iter().map(|s| scope_label(*s)).collect::<Vec<_>>().join(", ");
    let models = MODELS.iter().map(|(m, d)| format!("  model {m:<18} {d}")).collect::<Vec<_>>().join("\n");
    format!("Claude in sigil-top\n  {key_line}\n  {route_line}\n  tools Claude may use: {scopes} (SIGIL_AI_REMOTE_SCOPES=wallet,payments grants more)\n  \
             in use now: {}\n\nChoose it:\n  model claude              Claude Opus 5.5 (the default)\n{models}\n\n\
             Your words leave this computer only through SIGIL Veil: identifiers are hidden, recovery phrases and keys are refused, \
             and `privacy` lists every request. Payments are only ever proposed; you confirm them yourself.",
            model_in_use.unwrap_or("none"))
}

// ── the key box ──────────────────────────────────────────────────────────────────────────

pub(crate) struct KeyUi { pub(crate) input: String, pub(crate) note: Option<String> }

/// The result of the background key check, picked up by the screen loop.
pub(crate) static KEY_CHECK: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub(crate) fn open_key_box(app: &mut App) { app.claude_key_ui = Some(KeyUi { input: String::new(), note: None }); }

pub(crate) fn on_key(app: &mut App, k: KeyEvent) {
    let Some(ui) = app.claude_key_ui.as_mut() else { return };
    match k.code {
        KeyCode::Esc => { app.claude_key_ui = None; }
        KeyCode::Enter => {
            let typed = ui.input.trim().to_string();
            match save_key_in(&crate::flux_home(), &typed) {
                Ok(()) => {
                    app.claude_key_ui = None;
                    app.ai_msgs.push(("assistant".to_string(), format!("✓ Anthropic key saved ({}), owner-only. Checking it with Anthropic…", mask(&typed))));
                    std::thread::spawn(move || {
                        let msg = match verify_key(&typed) {
                            Ok(()) => "✓ Anthropic accepted the key. Type `model claude` to use Claude Opus 5.5 (or `claude` for the choices).".to_string(),
                            Err(e) => format!("⚠ {e}"),
                        };
                        if let Ok(mut g) = KEY_CHECK.lock() { *g = Some(msg); }
                    });
                }
                Err(e) => { ui.note = Some(e); }
            }
        }
        KeyCode::Backspace => { ui.input.pop(); ui.note = None; }
        KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => { ui.input.clear(); }
        KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
            if ui.input.len() < 300 && !c.is_whitespace() { ui.input.push(c); ui.note = None; }
        }
        _ => {}
    }
}

/// The box's text (pure). The key itself is never drawn: only its length and the last four characters.
pub(crate) fn key_box_lines(ui: &KeyUi) -> Vec<Line<'static>> {
    let n = ui.input.chars().count();
    let shown = if n == 0 { String::new() } else { format!("{} ({n} characters, ends …{})", "•".repeat(n.min(24)),
        ui.input.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<String>()) };
    let mut out = vec![
        Line::from(dim(" Paste your Anthropic API key and press Enter. It is saved owner-only on this")),
        Line::from(dim(" computer and never shown again. Get one at: Claude Console → API keys.")),
        Line::from(""),
        Line::from(vec![dim(" key  "), Span::styled(sa(format!("{shown}▏")), Style::default().fg(C_NEON_GOLD).add_modifier(Modifier::BOLD))]),
    ];
    if n > 0 {
        out.push(Line::from(if looks_like_key(&ui.input) {
            Span::styled(" looks like an Anthropic key ✓", Style::default().fg(C_NEON_GREEN))
        } else {
            Span::styled(" an Anthropic key starts with sk-ant-", Style::default().fg(C_NEON_GOLD))
        }));
    }
    if let Some(n) = &ui.note { out.push(Line::from(Span::styled(sa(format!(" {n}")), Style::default().fg(C_NEON_GOLD)))); }
    out.push(Line::from(""));
    out.push(Line::from(vec![Span::styled(" Enter", Style::default().fg(C_NEON_GOLD)), dim(" save   "),
        Span::styled("Esc", Style::default().fg(C_NEON_GOLD)), dim(" cancel   "), Span::styled("Ctrl+U", Style::default().fg(C_NEON_GOLD)), dim(" clear")]));
    out
}

pub(crate) fn draw(f: &mut Frame, app: &App, area: Rect) {
    let Some(ui) = app.claude_key_ui.as_ref() else { return };
    let lines = key_box_lines(ui);
    let w = 84u16.min(area.width.saturating_sub(2)).max(20.min(area.width));
    let h = (lines.len() as u16 + 2).min(area.height);
    let modal = Rect { x: area.x + area.width.saturating_sub(w) / 2, y: area.y + area.height.saturating_sub(h) / 2, width: w, height: h };
    f.render_widget(Clear, modal);
    let card = card_block(" 🔑 CLAUDE · ANTHROPIC API KEY", C_NEON_GOLD).border_style(Style::default().fg(C_NEON_GOLD)).style(Style::default().bg(C_BG));
    f.render_widget(Paragraph::new(lines).block(card), modal);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(tag: &str) -> String {
        let d = std::env::temp_dir().join(format!("sigil-claude-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.to_string_lossy().into_owned()
    }

    #[test]
    fn the_key_is_saved_owner_only_masked_and_forgotten() {
        let h = home("key");
        let k = format!("sk-ant-api03-{}", "x".repeat(40)) + "WXYZ";
        assert!(save_key_in(&h, "not a key").is_err());
        assert!(save_key_in(&h, &format!(" {k} \n")).is_ok());
        assert_eq!(load_key_in(&h).as_deref(), Some(k.as_str()));
        #[cfg(unix)]
        { use std::os::unix::fs::PermissionsExt; assert_eq!(std::fs::metadata(key_path_in(&h)).unwrap().permissions().mode() & 0o777, 0o600); }
        assert_eq!(mask(&k), "sk-ant-…WXYZ");
        assert!(!mask(&k).contains("xxxx"));
        assert_eq!(forget_key_in(&h), Ok(true));
        assert_eq!(load_key_in(&h), None);
        assert_eq!(forget_key_in(&h), Ok(false));
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn commands_and_models_are_recognised_narrowly() {
        assert_eq!(parse_command("claude"), Some(Cmd::Status));
        assert_eq!(parse_command("/claude key"), Some(Cmd::Key));
        assert_eq!(parse_command("Claude forget"), Some(Cmd::Forget));
        assert_eq!(parse_command("claude is it any good?"), None, "a question still reaches the AI");
        assert_eq!(parse_command("what is claude"), None);
        assert!(is_claude_model("claude-sonnet-5-5") && is_claude_model("claude") && !is_claude_model("qwen3:8b"));
        assert_eq!(resolve_alias("claude"), "claude-opus-5-5");
        assert_eq!(resolve_alias("claude-haiku"), "claude-haiku-5-5");
        assert!(wants_fallback("claude-opus-5-5") && wants_fallback("claude-sonnet-5-5") && !wants_fallback("claude-haiku-5-5"));
    }

    #[test]
    fn tools_take_anthropics_shape_and_inputs_are_checked() {
        let t = claude_tools(&json!([{"type": "function", "function": {"name": "sigil_balance", "description": "d",
            "parameters": {"type": "object", "properties": {"wallet": {"type": "string"}, "n": {"type": "integer"}}, "required": ["wallet"]}}}]));
        assert_eq!(t[0]["name"], "sigil_balance");
        assert_eq!(t[0]["input_schema"]["required"][0], "wallet");
        assert_eq!(t[0]["eager_input_streaming"], true);
        let schema = &t[0]["input_schema"];
        assert!(check_input(&json!({"wallet": "ab"}), schema).is_ok());
        assert!(check_input(&json!({}), schema).unwrap_err().contains("wallet"));
        assert!(check_input(&json!({"wallet": 5}), schema).is_err());
        assert!(check_input(&json!({"wallet": "a", "n": 1.5}), schema).is_err());
        assert!(check_input(&json!("x"), schema).is_err());
    }

    fn sse(events: &[Value]) -> String {
        events.iter().map(|e| format!("event: {}\ndata: {}\n\n", e["type"].as_str().unwrap(), e)).collect()
    }

    #[test]
    fn the_stream_is_assembled_into_the_exact_blocks() {
        let mut t = Turn::default();
        let evs = vec![
            json!({"type": "message_start", "message": {"model": "claude-opus-5-5", "usage": {"input_tokens": 12}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "SIG=="}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Let me "}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "check."}}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "sigil_network_status", "input": {}}}),
            json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"x\":"}}),
            json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": " 1}"}}),
            json!({"type": "content_block_stop", "index": 2}),
            json!({"type": "content_block_start", "index": 3, "content_block": {"type": "tool_use", "id": "toolu_2", "name": "sigil_supply", "input": {}}}),
            json!({"type": "content_block_delta", "index": 3, "delta": {"type": "input_json_delta", "partial_json": "{\"a\": \"unterminated"}}),
            json!({"type": "content_block_stop", "index": 3}),
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 30}}),
            json!({"type": "message_stop"}),
        ];
        let mut shown = Vec::new();
        for line in sse(&evs).lines() { if let Some(v) = sse_data(line) { shown.extend(t.feed(&v)); } }
        assert_eq!(shown, vec![Piece::Text("Let me ".into()), Piece::Text("check.".into())]);
        let b = t.blocks();
        assert_eq!(b[0], json!({"type": "thinking", "thinking": "", "signature": "SIG=="}), "thinking goes back unchanged");
        assert_eq!(b[1]["text"], "Let me check.");
        assert_eq!(b[2]["input"], json!({"x": 1}));
        assert_eq!(b[3]["input"], json!({}), "an unparseable input is never run");
        assert!(t.invalid.contains_key("toolu_2"));
        assert_eq!(t.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!((t.input_tokens, t.output_tokens), (12, 30));
        assert_eq!(t.tool_uses().len(), 2);
    }

    #[test]
    fn after_a_fallback_the_declined_models_blocks_are_left_out() {
        let blocks = vec![json!({"type": "thinking", "thinking": "", "signature": "a"}), json!({"type": "text", "text": "partial"}),
            json!({"type": "tool_use", "id": "t0", "name": "x", "input": {}}),
            json!({"type": "fallback", "from": {"model": "claude-opus-5-5"}, "to": {"model": "claude-opus-5"}}),
            json!({"type": "thinking", "thinking": "", "signature": "b"}), json!({"type": "text", "text": "rest"})];
        let e = echo_blocks(&blocks);
        let kinds: Vec<&str> = e.iter().map(|b| b["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, vec!["text", "fallback", "thinking", "text"]);
        let plain = vec![json!({"type": "thinking", "signature": "s"}), json!({"type": "text", "text": "t"})];
        assert_eq!(echo_blocks(&plain), plain, "no fallback: exactly as received");
    }

    #[test]
    fn history_becomes_alternating_messages_that_start_with_the_user() {
        let m = to_claude_messages(&[json!({"role": "assistant", "content": "hello, I am the AI"}), json!({"role": "user", "content": "a"}),
            json!({"role": "user", "content": "b"}), json!({"role": "assistant", "content": "c"}), json!({"role": "user", "content": "d"})]);
        assert_eq!(m, vec![json!({"role": "user", "content": "a\n\nb"}), json!({"role": "assistant", "content": "c"}), json!({"role": "user", "content": "d"})]);
    }

    /// A stand-in for api.anthropic.com: answers each request with the next SSE reply; returns (head, body) seen.
    fn fake_anthropic(replies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<(String, String)>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for reply in replies {
                let Ok((c, _)) = l.accept() else { break };
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut head, mut len) = (String::new(), 0usize);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" { break; }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") { len = v.trim().parse().unwrap_or(0); }
                    head.push_str(&line);
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                seen.push((head, String::from_utf8_lossy(&body).to_string()));
                let mut c = c;
                let _ = c.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", reply.len(), reply).as_bytes());
            }
            seen
        });
        (base, h)
    }

    #[test]
    fn a_turn_with_a_tool_round_trip_sends_the_blocks_back_exactly_and_answers_every_tool_use() {
        let _env = crate::flux_moe::tests::ai_model_env();
        let first = sse(&[
            json!({"type": "message_start", "message": {"model": "claude-opus-5-5", "usage": {"input_tokens": 50}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "SIG1"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_a", "name": "made_up_tool", "input": {}}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{}"}}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_b", "name": "sigil_create_wallet", "input": {}}}),
            json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"bad"}}),
            json!({"type": "content_block_stop", "index": 2}),
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 9}}),
            json!({"type": "message_stop"}),
        ]);
        let second = sse(&[
            json!({"type": "message_start", "message": {"model": "claude-opus-5-5", "usage": {"input_tokens": 70}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Done."}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 3}}),
            json!({"type": "message_stop"}),
        ]);
        let (api, srv) = fake_anthropic(vec![first, second]);
        let (tx, rx) = std::sync::mpsc::channel();
        let key = format!("sk-ant-test-{}", "k".repeat(30));
        chat_agent_claude_at("claude-opus-5-5", &[], "how is the network?", "", "http://127.0.0.1:9", &api, &key,
                             &AiRoute::Direct, None, None, flux_moe::RewriteMode::Off, &tx);
        drop(tx);
        let evs: Vec<StreamEv> = rx.iter().collect();
        let seen = srv.join().unwrap();
        assert_eq!(seen.len(), 2);
        let (head1, body1) = &seen[0];
        assert!(head1.contains(&format!("x-api-key: {key}")) && head1.contains("anthropic-version: 2026-10-21"));
        assert!(head1.contains("anthropic-beta: server-side-fallback-2026-07-01"));
        let b1: Value = serde_json::from_str(body1).unwrap();
        assert_eq!(b1["model"], "claude-opus-5-5");
        assert_eq!(b1["stream"], true);
        assert_eq!(b1["fallbacks"], "default");
        assert_eq!(b1["output_config"]["effort"], "medium");
        assert!(b1.get("thinking").is_none() && b1.get("temperature").is_none());
        assert!(b1["tools"].as_array().unwrap().iter().all(|t| t["eager_input_streaming"] == true));
        let names: Vec<&str> = b1["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(!names.contains(&"sigil_balance"), "an off-device model gets the network tools only by default");
        let b2: Value = serde_json::from_str(&seen[1].1).unwrap();
        let msgs = b2["messages"].as_array().unwrap();
        let assistant = &msgs[msgs.len() - 2];
        assert_eq!(assistant["content"][0], json!({"type": "thinking", "thinking": "", "signature": "SIG1"}), "thinking block echoed unchanged");
        let results = msgs.last().unwrap()["content"].as_array().unwrap();
        assert_eq!(results.len(), 2, "every tool_use gets a tool_result");
        assert_eq!(results[0]["tool_use_id"], "toolu_a");
        assert_eq!(results[0]["is_error"], true);
        assert_eq!(results[1]["tool_use_id"], "toolu_b");
        assert!(results[1]["content"].as_str().unwrap().contains("INVALID_JSON"), "invalid input answered, never run");
        assert!(evs.iter().any(|e| matches!(e, StreamEv::Token(t) if t == "Done.")));
        assert!(evs.iter().any(|e| matches!(e, StreamEv::Done { prompt_count: 70, eval_count: 3, .. })));
        assert!(!evs.iter().any(|e| matches!(e, StreamEv::Confirm { .. })), "an action with broken input is never offered");
    }

    #[test]
    fn a_refused_key_is_explained_in_plain_words() {
        assert!(friendly_error(401, r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#).contains("claude key"));
        assert!(friendly_error(429, r#"{"error":{"message":"slow down"}}"#).contains("slow down"));
    }
}
