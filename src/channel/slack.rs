//! Slack — the Web API client for outbound messages and the Socket Mode
//! (WebSocket) client for inbound (docs/channels.md). Trusted-side code
//! holds both tokens (from the vault); the box never does. Socket Mode keeps
//! roster's posture: dial out, never listen on the internet. Base URL is
//! overridable via SLACK_API_BASE so the executor can be tested against a mock.
//!
//! Channel machinery (trust, mode, memory settings, history) is shared with
//! Discord — it is channel-id keyed and platform-agnostic; Slack ids (C…, D…)
//! drop straight in.

use crate::channel::discord::{channel_mode, channel_trusted, persist_message, set_channel_trust};
use crate::util::now_rfc3339;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message as Ws;

fn base() -> String {
    std::env::var("SLACK_API_BASE").unwrap_or_else(|_| "https://slack.com/api".into())
}

/// One Web API POST with the bot token. Slack signals failure inside a 200
/// body (`ok: false`), so both layers are checked. Honors a 429 (Retry-After)
/// so a long, chunked reply isn't abandoned half-delivered under rate limiting.
async fn api(token: &str, method: &str, body: Value) -> Result<Value, String> {
    let client = reqwest::Client::new();
    let url = format!("{}/{method}", base());
    for attempt in 0..5 {
        let res = client
            .post(&url)
            .header("authorization", format!("Bearer {token}"))
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        if status.as_u16() == 429 {
            let wait = res
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(1.0);
            if attempt < 4 {
                tokio::time::sleep(std::time::Duration::from_secs_f64(
                    wait.clamp(0.0, 60.0) + 0.05,
                ))
                .await;
                continue;
            }
            return Err(format!(
                "slack {method} rate limited; gave up after retries"
            ));
        }
        let payload: Value = res.json().await.unwrap_or(Value::Null);
        if !status.is_success() || !payload["ok"].as_bool().unwrap_or(false) {
            return Err(format!(
                "slack {method} {status}: {}",
                payload["error"].as_str().unwrap_or("?")
            ));
        }
        return Ok(payload);
    }
    Err(format!("slack {method}: exhausted rate-limit retries"))
}

/// Slack's supported activity indicator for apps. Unlike Discord's typing
/// endpoint this is expressed as a thread status, but Slack renders it as
/// live work in the conversation and clears it when the app replies.
///
/// Status is best-effort: older workspaces and apps without the feature must
/// still be able to receive a normal reply.
struct ActiveStatus {
    thread_ts: String,
    refresh: tokio::task::AbortHandle,
}

fn active_statuses() -> &'static Mutex<HashMap<String, ActiveStatus>> {
    static ACTIVE: OnceLock<Mutex<HashMap<String, ActiveStatus>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn status_key(token: &str, channel_id: &str) -> String {
    format!("{token}\0{channel_id}")
}

async fn set_thinking(token: &str, channel_id: &str, thread_ts: &str) {
    // A warm session is serial, but a second message can move attention to a
    // different Slack thread before the first reply. Do not leave the old
    // thread showing activity until Slack's timeout.
    clear_thinking(token, channel_id).await;
    match api(
        token,
        "assistant.threads.setStatus",
        json!({
            "channel_id": channel_id,
            "thread_ts": thread_ts,
            "status": "is thinking…",
        }),
    )
    .await
    {
        Ok(_) => {
            let (token_owned, channel_owned, thread_owned) = (
                token.to_string(),
                channel_id.to_string(),
                thread_ts.to_string(),
            );
            let refresh = tokio::spawn(async move {
                loop {
                    // Slack expires a status after two minutes. Refresh before
                    // that, as Discord refreshes its shorter typing indicator.
                    tokio::time::sleep(Duration::from_secs(90)).await;
                    if api(
                        &token_owned,
                        "assistant.threads.setStatus",
                        json!({
                            "channel_id": &channel_owned,
                            "thread_ts": &thread_owned,
                            "status": "is thinking…",
                        }),
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
                }
            });
            active_statuses()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    status_key(token, channel_id),
                    ActiveStatus {
                        thread_ts: thread_ts.to_string(),
                        refresh: refresh.abort_handle(),
                    },
                );
        }
        Err(e) => eprintln!("slack: activity status unavailable: {e}"),
    }
}

async fn clear_thinking(token: &str, channel_id: &str) {
    let active = active_statuses()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&status_key(token, channel_id));
    let Some(active) = active else {
        return;
    };
    active.refresh.abort();
    if let Err(e) = api(
        token,
        "assistant.threads.setStatus",
        json!({
            "channel_id": channel_id,
            "thread_ts": active.thread_ts,
            "status": "",
        }),
    )
    .await
    {
        eprintln!("slack: could not clear activity status: {e}");
    }
}

/// Post a message. Returns the message ts (Slack's message id). `thread_ts`
/// replies inside a thread.
/// Post a message of any length: split at Slack's practical 4000-char
/// display limit on natural boundaries and send the chunks in order.
pub async fn post_chunked(
    token: &str,
    channel_id: &str,
    text: &str,
    thread_ts: Option<&str>,
) -> Result<String, String> {
    let mut last = String::new();
    for chunk in crate::util::chunk_message(text, 4000) {
        last = post_message(token, channel_id, &chunk, thread_ts).await?;
    }
    Ok(last)
}

pub async fn post_message(
    token: &str,
    channel_id: &str,
    text: &str,
    thread_ts: Option<&str>,
) -> Result<String, String> {
    let mut body = json!({ "channel": channel_id, "text": text });
    if let Some(ts) = thread_ts {
        body["thread_ts"] = json!(ts);
    }
    let res = api(token, "chat.postMessage", body).await?;
    clear_thinking(token, channel_id).await;
    Ok(res["ts"].as_str().unwrap_or("").to_string())
}

/// The bot's own name (`auth.test`) — the connections wizard derives the
/// connection's name from it ("slack-looper").
pub async fn bot_username(bot_token: &str) -> Result<String, String> {
    let me = api(bot_token, "auth.test", json!({})).await?;
    match me["user"].as_str() {
        Some(name) if !name.is_empty() => Ok(name.to_string()),
        _ => Err("auth.test returned no user".into()),
    }
}

/// Open (or fetch) a DM with a user. Returns the DM channel id (D…).
pub async fn open_dm(token: &str, user_id: &str) -> Result<String, String> {
    let res = api(token, "conversations.open", json!({ "users": user_id })).await?;
    res["channel"]["id"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "DM had no channel id".into())
}

// ── inbound: the Socket Mode client ──────────────────────────────────────────

struct SmError {
    fatal: bool,
    msg: String,
}

/// Durable per-channel replay cursor: the newest message ts this listener
/// has seen. Socket Mode replays nothing — an event that fires while no
/// socket is connected is gone — so this cursor is what lets a starting
/// listener fetch what arrived while the server was down
/// (`conversations.history` with `oldest` is exclusive: pass the cursor,
/// get strictly newer).
fn cursor_path(channel_id: &str) -> std::path::PathBuf {
    crate::paths::channel_dir(channel_id).join("slack-cursor.json")
}

fn read_cursor(channel_id: &str) -> Option<String> {
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(cursor_path(channel_id)).ok()?).ok()?;
    Some(v.get("last_ts")?.as_str()?.to_string())
}

fn write_cursor(channel_id: &str, ts: &str) {
    let path = cursor_path(channel_id);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, json!({ "last_ts": ts }).to_string());
}

fn thread_cursors_path(channel_id: &str) -> std::path::PathBuf {
    crate::paths::channel_dir(channel_id).join("slack-thread-cursors.json")
}

fn read_thread_cursors(channel_id: &str) -> std::collections::BTreeMap<String, String> {
    std::fs::read_to_string(thread_cursors_path(channel_id))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_thread_cursor(channel_id: &str, thread_ts: &str, message_ts: &str) {
    let Ok(_lock) = crate::statefile::FileLock::acquire(&format!("slack-threads-{channel_id}"))
    else {
        return;
    };
    let mut cursors = read_thread_cursors(channel_id);
    let current = cursors.entry(thread_ts.to_string()).or_default();
    if current.as_str() >= message_ts {
        return;
    }
    *current = message_ts.to_string();
    let path = thread_cursors_path(channel_id);
    if let Ok(body) = serde_json::to_vec_pretty(&cursors) {
        let _ = crate::statefile::write_atomic(&path, &body);
    }
}

/// A channel-dir name that is a Slack conversation id (C… channel, D… DM,
/// G… group) — distinguishes Slack dirs from Discord's all-digit snowflakes
/// and the terminal's `term-…` ids when baselining.
fn is_slack_channel_id(id: &str) -> bool {
    matches!(id.as_bytes().first(), Some(b'C' | b'D' | b'G'))
        && id.len() > 1
        && id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

const MAX_SLACK_FILE_BYTES: u64 = 25 * 1024 * 1024;
const MAX_SLACK_MESSAGE_FILES_BYTES: u64 = 50 * 1024 * 1024;

fn slack_file_name(file: &Value) -> String {
    let fallback = file["id"].as_str().unwrap_or("slack-file");
    let raw = file["name"]
        .as_str()
        .or_else(|| file["title"].as_str())
        .unwrap_or(fallback);
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or(fallback);
    let safe: String = leaf
        .chars()
        .map(|c| if c.is_control() { '_' } else { c })
        .collect();
    let safe = safe.trim_matches(['.', ' ']);
    if safe.is_empty() || safe.chars().all(|c| c == '_') {
        fallback.to_string()
    } else {
        safe.to_string()
    }
}

async fn slack_file_details(token: &str, file: &Value) -> Option<Value> {
    if file["file_access"].as_str() != Some("check_file_info") {
        return Some(file.clone());
    }
    let id = file["id"].as_str()?;
    api(token, "files.info", json!({ "file": id }))
        .await
        .ok()
        .and_then(|result| result.get("file").cloned())
}

/// Download Slack uploads into the same read-only channel `files/` mount
/// Discord uses. Downloads are authenticated, size-bounded before and during
/// transfer, and best-effort so a missing `files:read` scope never prevents
/// the message itself from reaching the room.
async fn download_slack_files(channel_id: &str, files: &Value, token: &str) {
    let Some(files) = files.as_array() else {
        return;
    };
    let dir =
        crate::paths::channel_dir(&crate::channel::links::logical_of(channel_id)).join("files");
    let mut message_bytes = 0u64;
    for stub in files {
        let Some(file) = slack_file_details(token, stub).await else {
            continue;
        };
        let declared = file["size"].as_u64().unwrap_or(0);
        if declared > MAX_SLACK_FILE_BYTES
            || message_bytes.saturating_add(declared) > MAX_SLACK_MESSAGE_FILES_BYTES
        {
            eprintln!(
                "slack: skipped oversized upload {} ({declared} bytes)",
                slack_file_name(&file)
            );
            continue;
        }
        let Some(url) = file["url_private_download"]
            .as_str()
            .or_else(|| file["url_private"].as_str())
        else {
            continue;
        };
        let Ok(mut response) = reqwest::Client::new()
            .get(url)
            .header("authorization", format!("Bearer {token}"))
            .send()
            .await
        else {
            continue;
        };
        if !response.status().is_success()
            || response
                .content_length()
                .is_some_and(|n| n > MAX_SLACK_FILE_BYTES)
        {
            continue;
        }
        let mut bytes = Vec::with_capacity(
            response
                .content_length()
                .unwrap_or(0)
                .min(MAX_SLACK_FILE_BYTES) as usize,
        );
        let mut too_large = false;
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    if bytes.len().saturating_add(chunk.len()) > MAX_SLACK_FILE_BYTES as usize
                        || message_bytes.saturating_add(bytes.len() as u64 + chunk.len() as u64)
                            > MAX_SLACK_MESSAGE_FILES_BYTES
                    {
                        too_large = true;
                        break;
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(_) => {
                    too_large = true;
                    break;
                }
            }
        }
        if too_large {
            eprintln!(
                "slack: stopped oversized upload {} while downloading",
                slack_file_name(&file)
            );
            continue;
        }
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let name = slack_file_name(&file);
        let mut destination = dir.join(&name);
        for suffix in 2..1000 {
            if !destination.exists() {
                break;
            }
            let path = std::path::Path::new(&name);
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
            let ext = path.extension().and_then(|s| s.to_str());
            destination = dir.join(match ext {
                Some(ext) => format!("{stem}-{suffix}.{ext}"),
                None => format!("{stem}-{suffix}"),
            });
        }
        if std::fs::write(destination, &bytes).is_ok() {
            message_bytes = message_bytes.saturating_add(bytes.len() as u64);
        }
    }
}

/// Fetch and handle everything that arrived while no socket was connected:
/// for every channel with a cursor, page `conversations.history` past it and
/// run each message down the exact same path as a live event. Channels never
/// seen before are baselined at their latest message without replaying
/// history. Known threads are fetched separately through
/// `conversations.replies`, because `conversations.history` returns only their
/// parent messages.
async fn catch_up(worker: &str, bot_token: &str, bot_user_id: &str, workspace: &str) {
    let mut users: HashMap<String, SlackUser> = HashMap::new();
    let mut conversations: HashMap<String, Option<Value>> = HashMap::new();
    let channels: Vec<String> = std::fs::read_dir(crate::paths::channels_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(String::from))
        .collect();
    for channel in channels {
        let cursor = match read_cursor(&channel) {
            Some(c) => Some(c),
            None if is_slack_channel_id(&channel) => {
                // Baseline: mark "caught up to now" without replaying the
                // pre-cursor past.
                if let Ok(res) = api(
                    bot_token,
                    "conversations.history",
                    json!({ "channel": channel, "limit": 1 }),
                )
                .await
                {
                    if let Some(ts) = res["messages"][0]["ts"].as_str() {
                        write_cursor(&channel, ts);
                    }
                }
                None // baselined; nothing to replay this round
            }
            None => None,
        };
        let Some(oldest) = cursor else { continue };

        // Bounded pages per channel, collected then replayed oldest-first.
        let mut missed: Vec<Value> = Vec::new();
        let mut page_cursor: Option<String> = None;
        for _page in 0..3 {
            let mut body = json!({ "channel": channel, "oldest": oldest, "limit": 100 });
            if let Some(c) = &page_cursor {
                body["cursor"] = json!(c);
            }
            // Lost access or a hiccup skips this channel, never the pass.
            let Ok(res) = api(bot_token, "conversations.history", body).await else {
                break;
            };
            missed.extend(res["messages"].as_array().cloned().unwrap_or_default());
            page_cursor = res["response_metadata"]["next_cursor"]
                .as_str()
                .filter(|c| !c.is_empty())
                .map(String::from);
            if page_cursor.is_none() {
                break;
            }
        }
        // History does not include thread replies. Revisit every thread we
        // have observed, plus new parents in this history page that advertise
        // replies. The bound protects reconnect from a pathological channel;
        // cursors make every successful pass incremental.
        let mut threads = read_thread_cursors(&channel);
        for message in &missed {
            if message["reply_count"].as_u64().unwrap_or(0) > 0 {
                if let Some(parent) = message["ts"].as_str() {
                    threads
                        .entry(parent.to_string())
                        .or_insert_with(|| parent.to_string());
                }
            }
        }
        // A thread may receive its very first reply while Roster is offline,
        // so it has no thread cursor yet and its old parent will not satisfy
        // the channel-level `oldest` filter. Inspect recent parents for a
        // latest_reply newer than the disconnect cursor.
        if let Ok(recent) = api(
            bot_token,
            "conversations.history",
            json!({ "channel": channel, "limit": 100 }),
        )
        .await
        {
            for parent in recent["messages"].as_array().into_iter().flatten() {
                let Some(parent_ts) = parent["ts"].as_str() else {
                    continue;
                };
                if parent["latest_reply"]
                    .as_str()
                    .is_some_and(|reply| reply > oldest.as_str())
                {
                    threads
                        .entry(parent_ts.to_string())
                        .or_insert_with(|| parent_ts.to_string());
                }
            }
        }
        let mut thread_roots: Vec<(String, String)> = threads.into_iter().collect();
        thread_roots.sort_by(|a, b| b.1.cmp(&a.1));
        thread_roots.truncate(50);
        for (parent, oldest_reply) in thread_roots {
            let mut page_cursor: Option<String> = None;
            for _page in 0..3 {
                let mut body = json!({
                    "channel": channel,
                    "ts": parent,
                    "oldest": oldest_reply,
                    "limit": 100,
                });
                if let Some(cursor) = &page_cursor {
                    body["cursor"] = json!(cursor);
                }
                let Ok(result) = api(bot_token, "conversations.replies", body).await else {
                    break;
                };
                for mut reply in result["messages"].as_array().cloned().unwrap_or_default() {
                    let ts = reply["ts"].as_str().unwrap_or("");
                    if ts.is_empty() || ts == parent || ts <= oldest_reply.as_str() {
                        continue;
                    }
                    if reply["thread_ts"].as_str().is_none() {
                        reply["thread_ts"] = json!(parent);
                    }
                    missed.push(reply);
                }
                page_cursor = result["response_metadata"]["next_cursor"]
                    .as_str()
                    .filter(|cursor| !cursor.is_empty())
                    .map(String::from);
                if page_cursor.is_none() {
                    break;
                }
            }
        }
        if missed.is_empty() {
            continue;
        }
        // History arrives newest-first; handle in the order people spoke.
        missed.sort_by(|a, b| {
            a["ts"]
                .as_str()
                .unwrap_or("")
                .partial_cmp(b["ts"].as_str().unwrap_or(""))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        missed.dedup_by(|a, b| a["ts"].as_str() == b["ts"].as_str());
        for mut event in missed {
            // History items carry no channel/channel_type — the live handler
            // needs both (a D… id is a DM, and DMs wake and auto-trust).
            event["channel"] = json!(channel);
            if channel.starts_with('D') {
                event["channel_type"] = json!("im");
            }
            if let Some(ts) = event["ts"].as_str() {
                // Advance past bot-authored messages too, so catch-up never
                // refetches the bot's own replies.
                write_cursor(&channel, ts);
                if let Some(thread_ts) = event["thread_ts"].as_str() {
                    write_thread_cursor(&channel, thread_ts, ts);
                }
            }
            handle_message(
                worker,
                &event,
                bot_user_id,
                bot_token,
                workspace,
                &mut users,
                &mut conversations,
            )
            .await;
        }
    }
}

/// Run Socket Mode for one worker: dial out, ack envelopes, dispatch events.
/// Reconnects on transient errors (Slack refreshes connections routinely);
/// stops on fatal ones (bad tokens).
pub async fn run_socket_mode(worker: &str, bot_token: &str, app_token: &str) {
    loop {
        match connect_once(worker, bot_token, app_token).await {
            Ok(()) => {} // routine disconnect envelope — reconnect immediately
            Err(e) if e.fatal => {
                eprintln!("slack socket-mode: {} — stopping.", e.msg);
                return;
            }
            Err(e) => {
                eprintln!("slack socket-mode: {} — reconnecting in 5s", e.msg);
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

async fn connect_once(worker: &str, bot_token: &str, app_token: &str) -> Result<(), SmError> {
    let transient = |m: String| SmError {
        fatal: false,
        msg: m,
    };
    let fatal = |m: String| SmError {
        fatal: true,
        msg: m,
    };

    // Who are we? (Also validates the bot token.)
    let me = api(bot_token, "auth.test", json!({}))
        .await
        .map_err(|e| fatal(format!("auth.test: {e}")))?;
    let bot_user_id = me["user_id"].as_str().unwrap_or("").to_string();
    let team = me["team"].as_str().unwrap_or("?").to_string();

    // A fresh Socket Mode URL each connect (they are single-use).
    let open = api(app_token, "apps.connections.open", json!({}))
        .await
        .map_err(|e| {
            if e.contains("invalid_auth") || e.contains("not_allowed") {
                fatal(format!("apps.connections.open: {e}"))
            } else {
                transient(format!("apps.connections.open: {e}"))
            }
        })?;
    let url = open["url"]
        .as_str()
        .ok_or_else(|| transient("no socket url".into()))?;

    let (ws, _) = tokio_tungstenite::connect_async(url)
        .await
        .map_err(|e| transient(format!("connect: {e}")))?;
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Ws>();
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if sink.send(m).await.is_err() {
                break;
            }
        }
    });

    eprintln!("slack: connected as {bot_user_id} to workspace \"{team}\"");

    let mut users: HashMap<String, SlackUser> = HashMap::new();
    let mut conversations: HashMap<String, Option<Value>> = HashMap::new();
    let result = loop {
        let msg = match stream.next().await {
            Some(Ok(Ws::Text(t))) => t,
            Some(Ok(Ws::Ping(p))) => {
                let _ = tx.send(Ws::Pong(p));
                continue;
            }
            Some(Ok(Ws::Close(_))) | None => break Err(transient("socket closed".into())),
            Some(Ok(_)) => continue,
            Some(Err(e)) => break Err(transient(format!("read: {e}"))),
        };
        let v: Value = match serde_json::from_str(&msg) {
            Ok(v) => v,
            Err(_) => continue,
        };
        match v["type"].as_str().unwrap_or("") {
            // Slack refreshes sockets on a schedule; this is routine, not an error.
            "disconnect" => break Ok(()),
            "hello" => {
                // Socket Mode replays nothing — fetch what arrived while no
                // socket was connected. Every connect, not just boot: the
                // gap between a drop and this reconnect loses events too.
                // Off the read loop so REST calls don't stall acks.
                let (w, t, b, team) = (
                    worker.to_string(),
                    bot_token.to_string(),
                    bot_user_id.clone(),
                    team.clone(),
                );
                tokio::spawn(async move {
                    catch_up(&w, &t, &b, &team).await;
                });
            }
            "slash_commands" => {
                // Ack before doing any disk or Web API work; Slack's command
                // deadline is three seconds. The temporary response_url carries
                // the eventual ephemeral result.
                if let Some(id) = v["envelope_id"].as_str() {
                    let _ = tx.send(Ws::text(json!({ "envelope_id": id }).to_string()));
                }
                let (w, t, team, payload) = (
                    worker.to_string(),
                    bot_token.to_string(),
                    team.clone(),
                    v["payload"].clone(),
                );
                tokio::spawn(async move {
                    handle_slash_command(&w, &payload, &t, &team).await;
                });
            }
            "events_api" => {
                // Ack FIRST — Slack redelivers unacked envelopes, which would
                // double-file work if handling were slow.
                if let Some(id) = v["envelope_id"].as_str() {
                    let _ = tx.send(Ws::text(json!({ "envelope_id": id }).to_string()));
                }
                let event = &v["payload"]["event"];
                if event["type"].as_str() == Some("message") {
                    // Suppress a redelivered event (ack lost / socket dropped)
                    // so the same message isn't handled — and answered — twice.
                    let event_id = v["payload"]["event_id"].as_str().unwrap_or("");
                    if !event_id.is_empty() && already_seen(event_id) {
                        continue;
                    }
                    // The replay cursor advances on every message seen live —
                    // bot-authored ones included, so catch-up never refetches
                    // the bot's own replies.
                    if let (Some(ch), Some(ts)) = (event["channel"].as_str(), event["ts"].as_str())
                    {
                        write_cursor(ch, ts);
                        if let Some(thread_ts) = event["thread_ts"].as_str() {
                            write_thread_cursor(ch, thread_ts, ts);
                        }
                    }
                    handle_message(
                        worker,
                        event,
                        &bot_user_id,
                        bot_token,
                        &team,
                        &mut users,
                        &mut conversations,
                    )
                    .await;
                }
            }
            _ => {}
        }
    };

    writer.abort();
    result
}

/// The useful part of users.info, cached per connection. Discord already
/// supplies a readable author label in each event; Slack supplies only a user
/// id, so this lookup provides parity as well as the admin bit.
#[derive(Clone)]
struct SlackUser {
    label: String,
    admin: bool,
}

async fn slack_user(
    token: &str,
    user_id: &str,
    cache: &mut HashMap<String, SlackUser>,
) -> SlackUser {
    if let Some(known) = cache.get(user_id) {
        return known.clone();
    }
    let user = api(token, "users.info", json!({ "user": user_id }))
        .await
        .map(|r| {
            let u = &r["user"];
            let label = [
                u["profile"]["display_name"].as_str(),
                u["profile"]["real_name"].as_str(),
                u["real_name"].as_str(),
                u["name"].as_str(),
            ]
            .into_iter()
            .flatten()
            .find(|s| !s.trim().is_empty())
            .unwrap_or(user_id)
            .to_string();
            SlackUser {
                label,
                admin: u["is_admin"].as_bool().unwrap_or(false)
                    || u["is_owner"].as_bool().unwrap_or(false),
            }
        })
        .unwrap_or_else(|_| SlackUser {
            label: user_id.to_string(),
            admin: false,
        });
    cache.insert(user_id.to_string(), user.clone());
    user
}

/// Learn the same stable room identity Discord receives in GUILD_CREATE.
/// `conversations.info` is optional: existing apps without the read scopes
/// keep working with id-based fallback metadata, and are tried only once per
/// conversation during a connection.
async fn record_conversation_meta(
    token: &str,
    channel_id: &str,
    workspace: &str,
    channel_type: Option<&str>,
    name_hint: Option<&str>,
    dm_user: Option<&SlackUser>,
    cache: &mut HashMap<String, Option<Value>>,
) {
    let is_dm = channel_type == Some("im") || channel_id.starts_with('D');
    if is_dm {
        let mut meta =
            crate::channel::discord::channel_meta(channel_id).unwrap_or_else(|| json!({}));
        meta["platform"] = json!("slack");
        meta["server"] = json!(workspace);
        meta["class"] = json!("dm");
        if let Some(user) = dm_user {
            meta["name"] = json!(format!("DM with {}", user.label));
        }
        crate::channel::discord::write_channel_meta(channel_id, &meta);
        return;
    }

    let existing = crate::channel::discord::channel_meta(channel_id);
    if existing
        .as_ref()
        .and_then(|meta| meta["name"].as_str())
        .is_some_and(|name| !name.is_empty())
    {
        return;
    }
    let details = if let Some(name) = name_hint.filter(|name| !name.is_empty()) {
        Some(json!({
            "name": name,
            "is_private": channel_type != Some("channel"),
            "is_mpim": channel_type == Some("mpim"),
        }))
    } else if let Some(known) = cache.get(channel_id) {
        known.clone()
    } else {
        let result = api(
            token,
            "conversations.info",
            json!({ "channel": channel_id }),
        )
        .await
        .ok()
        .and_then(|result| result.get("channel").cloned());
        cache.insert(channel_id.to_string(), result.clone());
        result
    };
    let mut meta = existing.unwrap_or_else(|| json!({}));
    meta["platform"] = json!("slack");
    meta["server"] = json!(workspace);
    let private = details
        .as_ref()
        .map(|channel| channel["is_private"].as_bool().unwrap_or(false))
        .unwrap_or(channel_type != Some("channel"));
    meta["class"] = json!(if private { "private" } else { "public" });
    if let Some(name) = details
        .as_ref()
        .and_then(|channel| channel["name"].as_str())
        .filter(|name| !name.is_empty())
    {
        meta["name"] = json!(name);
    }
    crate::channel::discord::write_channel_meta(channel_id, &meta);
}

async fn post_command_response(response_url: &str, text: &str) {
    let Ok(url) = reqwest::Url::parse(response_url) else {
        return;
    };
    let trusted_host = url.host_str().is_some_and(|host| {
        host == "slack.com"
            || host.ends_with(".slack.com")
            || host == "slack-gov.com"
            || host.ends_with(".slack-gov.com")
    });
    if url.scheme() != "https" || !trusted_host {
        eprintln!("slack: refused unexpected slash-command response URL");
        return;
    }
    let client = reqwest::Client::new();
    for chunk in crate::util::chunk_message(text, 4000) {
        match client
            .post(url.clone())
            .json(&json!({ "response_type": "ephemeral", "text": chunk }))
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => {}
            Ok(response) => {
                eprintln!("slack slash-command response failed: {}", response.status());
                break;
            }
            Err(error) => {
                eprintln!("slack slash-command response failed: {error}");
                break;
            }
        }
    }
}

fn slack_command_line(payload: &Value) -> String {
    let command = payload["command"]
        .as_str()
        .unwrap_or("/roster")
        .trim_start_matches('/');
    let text = payload["text"].as_str().unwrap_or("").trim();
    // Backward compatibility for apps that already registered the earlier
    // single-command surface: `/roster task ls` still means `/task ls`.
    if command == "roster" {
        if text.is_empty() {
            "/help".to_string()
        } else {
            format!("/{}", text.trim_start_matches('/'))
        }
    } else if text.is_empty() {
        format!("/{command}")
    } else {
        format!("/{command} {text}")
    }
}

/// Adapt Slack's direct slash commands into the same parser and executor used
/// by terminal commands and Discord's registered command tree.
async fn handle_slash_command(_worker: &str, payload: &Value, bot_token: &str, workspace: &str) {
    let response_url = payload["response_url"].as_str().unwrap_or("");
    let surface_id = payload["channel_id"].as_str().unwrap_or("");
    let user_id = payload["user_id"].as_str().unwrap_or("");
    if response_url.is_empty() || surface_id.is_empty() || user_id.is_empty() {
        return;
    }
    let mut users = HashMap::new();
    let mut conversations = HashMap::new();
    let user = slack_user(bot_token, user_id, &mut users).await;
    let is_dm =
        surface_id.starts_with('D') || payload["channel_name"].as_str() == Some("directmessage");
    record_conversation_meta(
        bot_token,
        surface_id,
        workspace,
        if is_dm { Some("im") } else { None },
        payload["channel_name"].as_str(),
        Some(&user),
        &mut conversations,
    )
    .await;
    let Some(channel_id) = crate::channel::links::admit(surface_id) else {
        post_command_response(
            response_url,
            "This room is not served. Name it with `roster channel add <name> <channel-id>`, or enable `[fleet] autoprovision`.",
        )
        .await;
        return;
    };
    if is_dm {
        if let Err(error) = set_channel_trust(surface_id, true) {
            eprintln!("slack: could not mark command DM {surface_id} trusted: {error}");
        }
    }
    let role = if is_dm {
        "trusted"
    } else if user.admin {
        "admin"
    } else if channel_trusted(&channel_id) {
        "trusted"
    } else {
        "untrusted"
    };
    let line = slack_command_line(payload);
    let call = match super::slash::parse(&line) {
        Ok(call) => call,
        Err(error) => {
            post_command_response(response_url, &error).await;
            return;
        }
    };
    let memory_context = crate::mind::memory::RunContext {
        provider: "slack".into(),
        channel_id: Some(channel_id.clone()),
        surface_id: Some(surface_id.to_string()),
        user_id: Some(user_id.to_string()),
        message_id: None,
        thread_ts: None,
        role: role.to_string(),
        is_dm,
        inbound: false,
        exposure: crate::mind::memory::Exposure::Conversation,
    };
    let output = super::slash::run(
        &channel_id,
        &call,
        surface_id,
        &memory_context,
        role,
        &format!("slack:{}", user.label),
    )
    .await;
    post_command_response(response_url, &output).await;
}

async fn handle_message(
    worker: &str,
    event: &Value,
    bot_user_id: &str,
    bot_token: &str,
    workspace: &str,
    users: &mut HashMap<String, SlackUser>,
    conversations: &mut HashMap<String, Option<Value>>,
) {
    // Never react to bots (including ourselves) — avoids reply loops. Skip noise
    // subtypes (edits, joins, thread broadcasts) but keep file_share: a DM with
    // a file and a caption is a real message the user expects an answer to.
    let subtype = event["subtype"].as_str();
    if event["bot_id"].as_str().is_some() || matches!(subtype, Some(s) if s != "file_share") {
        return;
    }
    let user_id = event["user"].as_str().unwrap_or("");
    if user_id.is_empty() || user_id == bot_user_id {
        return;
    }
    let surface_id = event["channel"].as_str().unwrap_or("");
    if surface_id.is_empty() {
        return;
    }
    let is_dm = event["channel_type"].as_str() == Some("im");
    let user = slack_user(bot_token, user_id, users).await;

    // Record what Slack taught us BEFORE autoprovisioning derives the stable
    // slug. The old order minted opaque names such as channel-d0…, and then
    // learned that the surface was a Slack DM too late to repair them.
    record_conversation_meta(
        bot_token,
        surface_id,
        workspace,
        event["channel_type"].as_str(),
        None,
        Some(&user),
        conversations,
    )
    .await;

    // The surface is where the message physically arrived; the channel is
    // the conversation it belongs to — identical until an operator links.
    let Some(channel_id) = crate::channel::links::admit(surface_id) else {
        return;
    };
    let channel_id = channel_id.as_str();
    if is_dm {
        // DMs are always trusted (1:1, sought-out).
        if let Err(e) = set_channel_trust(surface_id, true) {
            eprintln!("slack: could not mark DM channel {surface_id} trusted: {e}");
        }
    }
    let role = if is_dm {
        "trusted"
    } else if user.admin {
        "admin"
    } else if channel_trusted(channel_id) {
        "trusted"
    } else {
        "untrusted"
    };
    let text = event["text"].as_str().unwrap_or("");

    // Wake rule (same as Discord): a DM, an @mention, or a channel in "all"
    // mode. In "mention" mode ambient messages are persisted but don't wake.
    // Evaluated before persisting so a waking message snapshots exactly "the
    // channel before this message" for a fresh session's first turn.
    let mentioned = text.contains(&format!("<@{bot_user_id}>"));
    let wakes = is_dm || mentioned || channel_mode(channel_id) == "all";
    let history = if wakes {
        crate::channel::discord::recent_messages(
            channel_id,
            crate::channel::discord::HISTORY_SNAPSHOT_MAX,
        )
    } else {
        Vec::new()
    };

    persist_message(
        channel_id,
        &json!({
            // Slack's own send time, so caught-up messages land in history
            // with when they were SAID, not when the listener finally saw
            // them. (Slack ts is epoch-seconds with a decimal suffix.)
            "ts": rfc3339_from_slack_ts(event["ts"].as_str().unwrap_or("")),
            "slack_ts": event["ts"].as_str().unwrap_or(""),
            "thread_ts": event["thread_ts"].as_str(),
            "author_id": user_id, "author": &user.label, "role": role, "content": text,
            "attachments": event["files"].as_array().map(|files| {
                files.iter().map(slack_file_name).collect::<Vec<_>>()
            }).unwrap_or_default(),
        }),
    );
    download_slack_files(channel_id, &event["files"], bot_token).await;

    if !wakes {
        return;
    }

    let hint = if is_dm || mentioned {
        ""
    } else if crate::channel::discord::distinct_human_authors(channel_id) <= 1 {
        " [you're the only other person here — reply]"
    } else {
        " [group chat; you were not directly addressed — reply only if useful]"
    };
    // The host names the reply surface on EVERY turn — in a linked channel
    // because the reply goes where the person spoke THIS time, and in a
    // singleton channel because a model that only saw the instruction in the
    // system block sometimes answers in plain text, which a chat session
    // silently drops (see discord.rs).
    let routing = if channel_id != surface_id {
        format!(
            " [arrived via Slack — reply with slack_send to channel id {surface_id}, in mrkdwn]"
        )
    } else {
        format!(" [reply via slack_send to channel id {surface_id}, in mrkdwn]")
    };
    let context = crate::mind::memory::RunContext {
        provider: "slack".into(),
        channel_id: Some(channel_id.to_string()),
        surface_id: Some(surface_id.to_string()),
        user_id: Some(user_id.to_string()),
        message_id: event["ts"].as_str().map(String::from),
        // Reply back into the thread the message came from, when it was in one.
        thread_ts: event["thread_ts"].as_str().map(String::from),
        role: role.to_string(),
        is_dm,
        inbound: false, // live channel context carries ids; inbound marks relay tasks
        // a live Slack turn: conversation content is present.
        exposure: crate::mind::memory::Exposure::Conversation,
    };
    eprintln!(
        "slack: {} ({user_id}, {role}) in {channel_id} → session",
        user.label
    );
    if let Some(thread_ts) = event["thread_ts"].as_str().or_else(|| event["ts"].as_str()) {
        set_thinking(bot_token, surface_id, thread_ts).await;
    }
    route_to_session(
        worker,
        channel_id,
        surface_id,
        user.label,
        format!("{text}{hint}{routing}"),
        context,
        history,
        bot_token,
    )
    .await;
}

/// A Slack ts ("1721400000.123456") as RFC 3339, falling back to "now" for
/// anything unparseable — history records sort and read by this field.
fn rfc3339_from_slack_ts(ts: &str) -> String {
    ts.split('.')
        .next()
        .and_then(|s| s.parse::<i64>().ok())
        .and_then(|secs| time::OffsetDateTime::from_unix_timestamp(secs).ok())
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_else(now_rfc3339)
}

/// Have we already handled this Slack event id? Bounded and process-global, so it
/// survives the reconnects that cause redelivery. Returns true (and does nothing)
/// on a repeat; records and returns false on a first sighting.
fn already_seen(event_id: &str) -> bool {
    use std::collections::{HashSet, VecDeque};
    static SEEN: OnceLock<Mutex<(HashSet<String>, VecDeque<String>)>> = OnceLock::new();
    let m = SEEN.get_or_init(|| Mutex::new((HashSet::new(), VecDeque::new())));
    let mut g = m.lock().unwrap();
    if g.0.contains(event_id) {
        return true;
    }
    g.0.insert(event_id.to_string());
    g.1.push_back(event_id.to_string());
    if g.1.len() > 2048 {
        if let Some(old) = g.1.pop_front() {
            g.0.remove(&old);
        }
    }
    false
}

// ── conversation sessions: one warm box per active channel ────────────────────

fn sessions(
) -> &'static Mutex<HashMap<String, tokio::sync::mpsc::Sender<crate::run::boxed::SessionMessage>>> {
    static S: OnceLock<
        Mutex<HashMap<String, tokio::sync::mpsc::Sender<crate::run::boxed::SessionMessage>>>,
    > = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

const SESSION_IDLE_SECS: u64 = 90;

/// Deliver a message to the channel's live session, or start a new one —
/// the same warm-box pattern as Discord (idle exit, sender replaced on next
/// message). Slack's assistant thread status is set before routing and cleared
/// by the first reply or when the session ends.
#[allow(clippy::too_many_arguments)]
async fn route_to_session(
    // The listener's credential — the run keys on the channel, not on this.
    _listener: &str,
    channel_id: &str,
    surface_id: &str,
    author_label: String,
    text: String,
    context: crate::mind::memory::RunContext,
    history: Vec<Value>,
    bot_token: &str,
) {
    let start_context = context.clone();
    // The run's identity is the CHANNEL — one channel is one mind, so the
    // session's store, memory and subject are the room's. `worker` here names
    // the listener's credential, never the run.
    let worker = channel_id;
    // Linked same-provider surfaces land in one session; failure notes go to
    // the SURFACE the person is actually looking at.
    let key = crate::channel::discord::session_key(worker, channel_id);
    let message = crate::run::boxed::SessionMessage {
        text,
        author_label,
        context,
        history,
    };
    let delivered = {
        let map = sessions().lock().unwrap();
        match map.get(&key) {
            Some(tx) => tx
                .try_send(crate::run::boxed::SessionMessage {
                    text: message.text.clone(),
                    author_label: message.author_label.clone(),
                    context: message.context.clone(),
                    // A live session already holds its own turns.
                    history: Vec::new(),
                })
                .is_ok(),
            None => false,
        }
    };
    if delivered {
        return;
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<crate::run::boxed::SessionMessage>(64);
    let _ = tx.try_send(message);
    sessions().lock().unwrap().insert(key.clone(), tx);
    let (w, run_id) = (worker.to_string(), crate::run::boxed::new_run_id());
    let (channel_owned, token_owned) = (surface_id.to_string(), bot_token.to_string());
    let session_map_key = key;
    let thread = start_context.thread_ts.clone();
    tokio::spawn(async move {
        let failed = crate::run::boxed::run_session(
            &w,
            &run_id,
            crate::mind::context::RunSurface::SlackSession,
            start_context,
            rx,
            SESSION_IDLE_SECS,
            None,
        )
        .await
        .err()
        .map(|e| e.to_string());
        {
            let mut map = sessions().lock().unwrap();
            if map
                .get(&session_map_key)
                .map(|tx| tx.is_closed())
                .unwrap_or(false)
            {
                map.remove(&session_map_key);
            }
        }
        if let Some(msg) = failed {
            eprintln!("slack session error: {msg}");
            let _ = post_message(
                &token_owned,
                &channel_owned,
                "⚠️ I couldn't finish that just now — my box failed to start or exited early. Nothing unsaved was kept; please try again in a moment.",
                thread.as_deref(),
            )
            .await;
        }
        clear_thinking(&token_owned, &channel_owned).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn slack_cursor_roundtrips_and_ids_classify() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());

        write_cursor("C0123ABCD", "1721400000.000100");
        assert_eq!(
            read_cursor("C0123ABCD").as_deref(),
            Some("1721400000.000100")
        );
        write_cursor("C0123ABCD", "1721400009.000001");
        assert_eq!(
            read_cursor("C0123ABCD").as_deref(),
            Some("1721400009.000001")
        );
        write_thread_cursor("C0123ABCD", "1721400000.000100", "1721400001.000200");
        write_thread_cursor("C0123ABCD", "1721400000.000100", "1721400002.000300");
        assert_eq!(
            read_thread_cursors("C0123ABCD")
                .get("1721400000.000100")
                .map(String::as_str),
            Some("1721400002.000300")
        );
        assert_eq!(read_cursor("D0DMDMDMD"), None);

        // Baseline targeting: Slack ids only — never Discord snowflakes or
        // term channels.
        assert!(is_slack_channel_id("C0123ABCD"));
        assert!(is_slack_channel_id("D0DMDMDMD"));
        assert!(is_slack_channel_id("G0GROUPID"));
        assert!(!is_slack_channel_id("1451951375079571628")); // discord
        assert!(!is_slack_channel_id("term-manas-dobby"));
        assert!(!is_slack_channel_id("C")); // a bare prefix is not an id
    }

    #[test]
    fn slack_ts_renders_rfc3339_with_now_fallback() {
        assert_eq!(
            rfc3339_from_slack_ts("1721400000.123456"),
            "2024-07-19T14:40:00Z"
        );
        // Unparseable ts still yields a timestamp (now), never a panic.
        assert!(rfc3339_from_slack_ts("not-a-ts").ends_with('Z'));
    }

    #[test]
    fn slack_file_names_cannot_escape_the_channel_store() {
        assert_eq!(
            slack_file_name(&json!({ "id": "F1", "name": "../../notes.txt" })),
            "notes.txt"
        );
        assert_eq!(slack_file_name(&json!({ "id": "F2", "name": "\n" })), "F2");
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn slack_channel_metadata_is_readable_before_adoption() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());
        let mut cache = HashMap::new();

        record_conversation_meta(
            "token",
            "C0123ABCD",
            "Pirogram",
            Some("channel"),
            Some("general"),
            None,
            &mut cache,
        )
        .await;

        let meta = crate::channel::discord::channel_meta("C0123ABCD").unwrap();
        assert_eq!(meta["server"], "Pirogram");
        assert_eq!(meta["name"], "general");
        assert_eq!(meta["class"], "public");
        assert_eq!(
            crate::channel::slug::derive("C0123ABCD", Some(&meta)),
            "slack-pirogram-general"
        );
    }

    async fn mock_slack(seen: Arc<Mutex<Vec<(String, String)>>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let seen = seen.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    let (path, body) = loop {
                        let text = String::from_utf8_lossy(&buf).to_string();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let want: usize = head
                                .lines()
                                .find_map(|line| {
                                    line.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse().ok())
                                })
                                .unwrap_or(0);
                            if body.len() >= want {
                                let path = head
                                    .lines()
                                    .next()
                                    .and_then(|line| line.split_whitespace().nth(1))
                                    .unwrap_or("")
                                    .to_string();
                                break (path, body[..want].to_string());
                            }
                        }
                        match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        }
                    };
                    seen.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((path, body));
                    let body = r#"{"ok":true,"ts":"123.456"}"#;
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    async fn mock_slack_file(seen_authorization: Arc<Mutex<String>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            while !buf.windows(4).any(|window| window == b"\r\n\r\n") {
                match sock.read(&mut tmp).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
            let head = String::from_utf8_lossy(&buf);
            let auth = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("authorization")
                        .then(|| value.trim().to_string())
                })
                .unwrap_or_default();
            *seen_authorization.lock().unwrap_or_else(|e| e.into_inner()) = auth;
            let body = "hello from slack";
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/octet-stream\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(reply.as_bytes()).await;
        });
        format!("http://{addr}/file")
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn slack_uploads_land_in_the_channel_files_mount() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());
        let auth = Arc::new(Mutex::new(String::new()));
        let url = mock_slack_file(auth.clone()).await;

        download_slack_files(
            "ops",
            &json!([{
                "id": "F123",
                "name": "notes.txt",
                "size": 16,
                "url_private_download": url,
            }]),
            "xoxb-secret",
        )
        .await;

        assert_eq!(
            std::fs::read_to_string(crate::paths::channel_dir("ops").join("files/notes.txt"))
                .unwrap(),
            "hello from slack"
        );
        assert_eq!(
            auth.lock().unwrap_or_else(|e| e.into_inner()).as_str(),
            "Bearer xoxb-secret"
        );
    }

    #[test]
    fn slack_uses_direct_commands_and_keeps_roster_as_an_alias() {
        assert_eq!(
            slack_command_line(&json!({ "command": "/task", "text": "add check deploy" })),
            "/task add check deploy"
        );
        assert_eq!(
            slack_command_line(&json!({ "command": "/status", "text": "" })),
            "/status"
        );
        assert_eq!(
            slack_command_line(&json!({ "command": "/roster", "text": "approvals ls" })),
            "/approvals ls"
        );
        assert_eq!(
            slack_command_line(&json!({ "command": "/roster", "text": "" })),
            "/help"
        );
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn reply_clears_slack_activity_status() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let base = mock_slack(seen.clone()).await;
        std::env::set_var("SLACK_API_BASE", base);

        set_thinking("token", "D123", "100.200").await;
        post_message("token", "D123", "hello", None).await.unwrap();

        let calls = seen.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(calls.len(), 3);
        assert!(calls[0].0.ends_with("/assistant.threads.setStatus"));
        assert_eq!(
            serde_json::from_str::<Value>(&calls[0].1).unwrap()["status"],
            "is thinking…"
        );
        assert!(calls[1].0.ends_with("/chat.postMessage"));
        assert!(calls[2].0.ends_with("/assistant.threads.setStatus"));
        assert_eq!(
            serde_json::from_str::<Value>(&calls[2].1).unwrap()["status"],
            ""
        );
        assert!(active_statuses()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&status_key("token", "D123"))
            .is_none());
        std::env::remove_var("SLACK_API_BASE");
    }
}
