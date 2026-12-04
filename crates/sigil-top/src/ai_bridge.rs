//! The SIGIL OS AI console ↔ sigil-top's AI (10.8.4, 2026-12-04; Viktor: "make the ai wallet console in sigil os work
//! with flux moe so that if im using the ai from the webui sigil os feature in the tuis ai i can see whats going on").
//!
//! Before: the SIGIL OS console talked to ollama straight from the browser, so the TUI never saw it, and it skipped
//! SIGIL Veil and the tool rules. Now, when SIGIL OS is opened from sigil-top ([W]), its console posts to
//! `POST /api/v1/ai/chat` on this computer. That runs the SAME engine as the AI tab (the local model through
//! `ai_tools::chat_agent`, or Claude through `claude_ai::chat_agent_claude`), streams each event back as one JSON line,
//! and mirrors the conversation into the AI tab marked 🌐, so the screen shows what the web console is doing.
//! The route needs the local signer's session key (serve.rs), so only sigil-top's own pages can use it.
//! Actions (create wallet, start mining) are never run from the web: the console is told to confirm them in the AI tab.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{mpsc, Mutex, RwLock};

use serde_json::{json, Value};

use crate::flux_moe::StreamEv;

/// What the AI tab is told about a web conversation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WebEv { User(String), Token(String), Tool(String), Note(String), Done }

static QUEUE: Mutex<VecDeque<WebEv>> = Mutex::new(VecDeque::new());
/// The AI tab's current model and node API base, published by the screen every tick.
static NOW: RwLock<Option<(Option<String>, String)>> = RwLock::new(None);

pub(crate) fn mirror(ev: WebEv) {
    if let Ok(mut q) = QUEUE.lock() {
        if q.len() < 5000 { q.push_back(ev); }
    }
}

pub(crate) fn drain() -> Vec<WebEv> {
    QUEUE.lock().map(|mut q| q.drain(..).collect()).unwrap_or_default()
}

pub(crate) fn publish(model: Option<&str>, api_base: &str) {
    if let Ok(mut g) = NOW.write() { *g = Some((model.map(str::to_string), api_base.to_string())); }
}

/// The model a web turn uses: the AI tab's choice when the screen runs; else the saved / env choice; else the first
/// installed local model. `None` = no AI here yet.
pub(crate) fn model_for_web() -> Option<String> {
    if let Some((Some(m), _)) = NOW.read().ok().and_then(|g| g.clone()) { return Some(m); }
    if let Some((tag, _)) = crate::flux_moe::explicit_model_choice() { return Some(tag); }
    crate::flux_moe::list_models().into_iter().next()
}

fn api_base_for_web() -> String {
    NOW.read().ok().and_then(|g| g.clone()).map(|(_, b)| b).filter(|b| !b.is_empty())
        .unwrap_or_else(|| crate::top_core::NETWORK_NODE_URL.to_string())
}

/// `GET /api/v1/ai/status`: what the console may show (never the key).
pub(crate) fn status_json() -> String {
    let model = model_for_web();
    let claude = model.as_deref().is_some_and(crate::claude_ai::is_claude_model);
    json!({
        "ok": true,
        "model": model,
        "provider": if model.is_none() { "none" } else if claude { "claude" } else { "local" },
        "claude_key_saved": crate::claude_ai::key().is_some(),
        "mirrors_to": "sigil-top AI tab",
    }).to_string()
}

/// `POST /api/v1/ai/claude-key` with `{"key": "sk-ant-…"}` or `{"forget": true}`.
pub(crate) fn claude_key_json(body: &[u8]) -> (u16, String) {
    let Ok(v) = serde_json::from_slice::<Value>(body) else { return (400, json!({"ok": false, "error": "body must be JSON"}).to_string()) };
    let home = crate::flux_home();
    if v.get("forget").and_then(|f| f.as_bool()) == Some(true) {
        return match crate::claude_ai::forget_key_in(&home) {
            Ok(_) => { mirror(WebEv::Note("the web console removed the saved Anthropic key".into())); (200, json!({"ok": true}).to_string()) }
            Err(e) => (500, json!({"ok": false, "error": e}).to_string()),
        };
    }
    let k = v.get("key").and_then(|k| k.as_str()).unwrap_or("");
    match crate::claude_ai::save_key_in(&home, k) {
        Ok(()) => {
            let checked = crate::claude_ai::verify_key(k);
            mirror(WebEv::Note(format!("the web console saved an Anthropic key ({}){}", crate::claude_ai::mask(k),
                if checked.is_ok() { ", and Anthropic accepted it" } else { "" })));
            match checked {
                Ok(()) => (200, json!({"ok": true, "key": crate::claude_ai::mask(k), "accepted": true}).to_string()),
                Err(e) => (200, json!({"ok": true, "key": crate::claude_ai::mask(k), "accepted": false, "warning": e}).to_string()),
            }
        }
        Err(e) => (400, json!({"ok": false, "error": e}).to_string()),
    }
}

/// The request: `{"message": "...", "history": [["user","..."],["assistant","..."], ...]}` (history optional).
pub(crate) fn parse_chat(body: &[u8]) -> Result<(String, Vec<(String, String)>), String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "body must be JSON".to_string())?;
    let msg = v.get("message").and_then(|m| m.as_str()).unwrap_or("").trim().to_string();
    if msg.is_empty() { return Err("message is empty".into()); }
    if msg.chars().count() > 8000 { return Err("message is longer than 8,000 characters".into()); }
    let mut history = Vec::new();
    for h in v.get("history").and_then(|h| h.as_array()).into_iter().flatten().rev().take(40).collect::<Vec<_>>().into_iter().rev() {
        let (Some(r), Some(c)) = (h.get(0).and_then(|x| x.as_str()), h.get(1).and_then(|x| x.as_str())) else { continue };
        if (r == "user" || r == "assistant") && !c.is_empty() { history.push((r.to_string(), c.chars().take(8000).collect())); }
    }
    Ok((msg, history))
}

/// One engine event as the console's JSON line (None = not shown on the web).
pub(crate) fn event_line(ev: &StreamEv) -> Option<Value> {
    Some(match ev {
        StreamEv::Token(t) => json!({"t": "token", "v": t}),
        StreamEv::ToolRan(l) => json!({"t": "tool", "v": l}),
        StreamEv::Whole(w) => json!({"t": "whole", "v": w}),
        StreamEv::Confirm { summary, .. } => json!({"t": "confirm", "v": format!("{summary} — confirm this in sigil-top's AI tab; the web console never runs it")}),
        StreamEv::Done { eval_count, eval_ns, prompt_count, reason } =>
            json!({"t": "done", "tokens": eval_count, "prompt_tokens": prompt_count, "ms": eval_ns / 1_000_000, "reason": reason}),
        StreamEv::Thinking(_) | StreamEv::ToolCalls(_) => return None,
    })
}

/// `POST /api/v1/ai/chat`: run one turn and stream it back as JSON lines, mirroring it into the AI tab.
pub(crate) fn serve_chat(stream: &mut std::net::TcpStream, body: &[u8]) {
    let fail = |stream: &mut std::net::TcpStream, code: &str, e: &str| {
        let b = json!({"ok": false, "error": e}).to_string();
        let _ = stream.write_all(format!("HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).as_bytes());
    };
    let (msg, history) = match parse_chat(body) { Ok(x) => x, Err(e) => return fail(stream, "400 Bad Request", &e) };
    let Some(model) = model_for_web() else {
        return fail(stream, "503 Service Unavailable", "no AI model here yet: open sigil-top's AI tab (it sets one up), or type `claude key` there to use Claude");
    };
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson; charset=utf-8\r\nCache-Control: no-store\r\nX-Sigil-AI-Model: {model}\r\nConnection: close\r\n\r\n");
    if stream.write_all(head.as_bytes()).is_err() { return; }
    let _ = stream.write_all(format!("{}\n", json!({"t": "start", "model": model})).as_bytes());
    let _ = stream.flush();
    mirror(WebEv::User(msg.clone()));
    let (tx, rx) = mpsc::channel();
    let base = api_base_for_web();
    let extra = "\n\nThis conversation is in the SIGIL OS web console; sigil-top shows it in its AI tab too.".to_string();
    let m = model.clone();
    std::thread::spawn(move || {
        if crate::claude_ai::is_claude_model(&m) {
            crate::claude_ai::chat_agent_claude(&m, &history, &msg, &extra, &base, &tx);
        } else {
            crate::ai_tools::chat_agent(&m, &history, &msg, &extra, &base, &tx);
        }
    });
    for ev in rx {
        let end = matches!(ev, StreamEv::Done { .. } | StreamEv::Whole(_) | StreamEv::Confirm { .. });
        match &ev {
            StreamEv::Token(t) => mirror(WebEv::Token(t.clone())),
            StreamEv::ToolRan(l) => mirror(WebEv::Tool(l.clone())),
            StreamEv::Whole(w) => { mirror(WebEv::Token(w.clone())); }
            StreamEv::Confirm { summary, .. } => mirror(WebEv::Note(format!("the web console's AI asked to: {summary}. Nothing was run; type it here if you want it."))),
            _ => {}
        }
        if let Some(line) = event_line(&ev) {
            // a console that went away stops the turn: dropping `rx` makes the engine's next send fail
            if stream.write_all(format!("{line}\n").as_bytes()).is_err() || stream.flush().is_err() { break; }
        }
        if end { break; }
    }
    mirror(WebEv::Done);
}

/// Every screen frame: tell the web route which model + node the AI tab uses, show web-console turns in the AI tab
/// (🌐), and pick up the result of a Claude key check.
pub(crate) fn tick(app: &mut crate::App) {
    publish(app.ai_model.as_deref(), &crate::kgauge_ui::api_base_of(&app.cfg.api));
    if let Ok(mut g) = crate::claude_ai::KEY_CHECK.lock() {
        if let Some(m) = g.take() { app.ai_msgs.push(("assistant".to_string(), m)); }
    }
    for ev in drain() {
        match ev {
            WebEv::User(m) => { app.ai_msgs.push(("user".to_string(), format!("🌐 {m}"))); app.web_ai_idx = None; }
            WebEv::Token(t) => {
                // keep streaming into the same 🌐 answer, even if the AI tab's own turn added lines meanwhile
                let at = app.web_ai_idx.filter(|&i| app.ai_msgs.get(i).is_some_and(|(r, c)| r == "assistant" && c.starts_with('🌐')));
                let i = match at { Some(i) => i, None => { app.ai_msgs.push(("assistant".to_string(), "🌐 ".to_string())); app.ai_msgs.len() - 1 } };
                app.ai_msgs[i].1.push_str(&t);
                app.web_ai_idx = Some(i);
            }
            WebEv::Tool(l) => { app.ai_msgs.push(("tool".to_string(), format!("🌐 {l}"))); app.web_ai_idx = None; }
            WebEv::Note(n) => { app.ai_msgs.push(("assistant".to_string(), format!("🌐 {n}"))); app.web_ai_idx = None; }
            WebEv::Done => { app.web_ai_idx = None; }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_request_is_parsed_with_limits() {
        let (m, h) = parse_chat(br#"{"message":" hi ","history":[["user","a"],["assistant","b"],["system","x"],["user",""]]}"#).unwrap();
        assert_eq!(m, "hi");
        assert_eq!(h, vec![("user".to_string(), "a".to_string()), ("assistant".to_string(), "b".to_string())]);
        assert!(parse_chat(br#"{"message":"   "}"#).is_err());
        assert!(parse_chat(b"nope").is_err());
        let long = format!(r#"{{"message":"{}"}}"#, "x".repeat(8001));
        assert!(parse_chat(long.as_bytes()).is_err());
    }

    #[test]
    fn engine_events_become_console_lines_and_actions_are_never_run_from_the_web() {
        assert_eq!(event_line(&StreamEv::Token("a".into())).unwrap()["t"], "token");
        assert!(event_line(&StreamEv::Thinking("x".into())).is_none());
        let c = event_line(&StreamEv::Confirm { name: "sigil_start_mining".into(), args: json!({}), summary: "start mining".into() }).unwrap();
        assert!(c["v"].as_str().unwrap().contains("never runs it"));
        let d = event_line(&StreamEv::Done { eval_count: 5, eval_ns: 2_000_000, prompt_count: 9, reason: "end_turn".into() }).unwrap();
        assert_eq!((d["tokens"].as_u64(), d["ms"].as_u64()), (Some(5), Some(2)));
    }

    #[test]
    fn the_mirror_queue_hands_events_to_the_screen_once() {
        let _ = drain();
        mirror(WebEv::User("q".into()));
        mirror(WebEv::Token("a".into()));
        assert_eq!(drain(), vec![WebEv::User("q".into()), WebEv::Token("a".into())]);
        assert!(drain().is_empty());
    }
}
