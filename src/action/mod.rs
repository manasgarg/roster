//! Actions — the box proposes a consequential action by POSTing an envelope to
//! the gateway's action host (`actions.roster.internal`). The gateway attributes
//! it to the worker (identity token on the CONNECT, un-spoofable), checks the
//! admin's action grants + the trust ladder, and either executes it now (auto)
//! or files a durable gate. Executors run trusted-side and hold the real
//! credentials the box never sees. See docs/actions-and-trust.md.

pub mod gate;
pub mod smtp;
pub mod trust;

use crate::action::gate::Gate;
use crate::action::trust::TrustRule;
use crate::gateway::proxy::Body;
use crate::mind::journal;
use crate::paths;
use crate::util::now_rfc3339;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Response, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::Write;

/// The sentinel host the box POSTs action envelopes to. It never leaves the
/// gateway: all box HTTPS is proxied, so this arrives as CONNECT + a
/// TLS-terminated POST the gateway handles internally instead of forwarding.
pub const ACTION_HOST: &str = "actions.roster.internal";

// ── the envelope + admin policy ──────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct Envelope {
    pub intent: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub task_id: String,
}

fn org_scope() -> String {
    "org".to_string()
}
fn gate_default() -> String {
    "gate".to_string()
}

/// An admin-declared action a worker may propose (compiled from `[[action]]`).
#[derive(Debug, Clone, Deserialize)]
pub struct ActionGrant {
    #[serde(default = "org_scope")]
    pub scope: String,
    pub name: String,
    pub executor: String,
    /// Default trust level (T0 = "gate"); the trust ladder can override per payload.
    #[serde(default = "gate_default")]
    pub trust: String,
    /// When true, resolving a gate for this action files a continuation task so
    /// the worker can react to the outcome (§3.5). Default: just close the task.
    #[serde(default)]
    pub wake_on_resolve: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ActionPolicy {
    #[serde(default)]
    pub actions: Vec<ActionGrant>,
    #[serde(default)]
    pub trust: Vec<TrustRule>,
}

pub fn load_action_policy() -> ActionPolicy {
    crate::config::snapshot()
        .map(|c| c.actions.clone())
        .unwrap_or_default()
}

fn grant_for<'a>(policy: &'a ActionPolicy, worker: &str, intent: &str) -> Option<&'a ActionGrant> {
    policy
        .actions
        .iter()
        .find(|a| crate::gateway::scope::applies(&a.scope, worker) && a.name == intent)
}

/// Is a channel-send payload targeting a channel an admin marked trusted?
/// (The trust store is channel-id keyed and platform-agnostic.)
fn channel_payload_trusted(payload: &Value) -> bool {
    payload
        .get("channel_id")
        .and_then(|v| v.as_str())
        .map(crate::channel::discord::channel_trusted)
        .unwrap_or(false)
}

// ── the gateway's action decision ────────────────────────────────────────────

fn reply(status: StatusCode, v: Value) -> Response<Body> {
    let mut resp = Response::new(
        Full::new(Bytes::from(v.to_string()))
            .map_err(|n| match n {})
            .boxed(),
    );
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        "application/json".parse().unwrap(),
    );
    resp
}

/// Route a request to the action host. `worker` is resolved from the identity
/// token. POST /submit proposes an action; GET /gates and /journal are the
/// worker's read-only view of its own state (the box's cross-run awareness).
pub async fn handle_action(
    worker: &str,
    trusted_run_id: &str,
    method: &str,
    path: &str,
    body: &[u8],
) -> Response<Body> {
    match (method, path) {
        ("POST", "/submit") => submit(worker, trusted_run_id, body).await,
        ("POST", "/outcome") => outcome(worker, trusted_run_id, body),
        ("GET", "/gates") => {
            let gates: Vec<Value> = crate::action::gate::for_worker(worker)
                .iter()
                .map(|g| g.summary())
                .collect();
            reply(StatusCode::OK, json!({ "gates": gates }))
        }
        ("GET", "/journal") => reply(
            StatusCode::OK,
            json!({ "events": journal::tail(worker, 30) }),
        ),
        _ => reply(
            StatusCode::NOT_FOUND,
            json!({ "status": "error", "error": "unknown action endpoint" }),
        ),
    }
}

/// The worker's outcome report for its task run — part of the task protocol,
/// not a granted action. The claim is recorded as evidence (journal +
/// run manifest); the host still attests the task's state when the box ends.
/// A run that ends silently after refused calls is attested failed.
fn outcome(worker: &str, trusted_run_id: &str, body: &[u8]) -> Response<Body> {
    if trusted_run_id.is_empty() {
        return reply(
            StatusCode::FORBIDDEN,
            json!({ "status": "error", "error": "an outcome report needs a trusted run context" }),
        );
    }
    let v: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            return reply(
                StatusCode::BAD_REQUEST,
                json!({ "status": "error", "error": format!("bad outcome body: {e}") }),
            )
        }
    };
    let status = v.get("status").and_then(Value::as_str).unwrap_or("");
    if !matches!(status, "completed" | "failed") {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({ "status": "error", "error": "outcome status must be \"completed\" or \"failed\"" }),
        );
    }
    let note = v
        .get("note")
        .and_then(Value::as_str)
        .filter(|n| !n.trim().is_empty());
    if let Err(e) = crate::run::runlog::record_outcome_report(trusted_run_id, status, note) {
        return reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "status": "error", "error": format!("could not record the report: {e}") }),
        );
    }
    journal::append(
        worker,
        trusted_run_id,
        "outcome-reported",
        json!({ "status": status, "note": note }),
    );
    reply(StatusCode::OK, json!({ "status": "done" }))
}

/// Handle one action envelope: attribute, authorize, and either execute now or
/// file a gate.
async fn submit(worker: &str, trusted_run_id: &str, body: &[u8]) -> Response<Body> {
    let env: Envelope = match serde_json::from_slice(body) {
        Ok(e) => e,
        Err(e) => {
            return reply(
                StatusCode::BAD_REQUEST,
                json!({ "status": "error", "error": format!("bad envelope: {e}") }),
            )
        }
    };
    let run_id = if trusted_run_id.is_empty() {
        env.run_id.clone()
    } else {
        trusted_run_id.to_string()
    };
    let policy = load_action_policy();
    let Some(grant) = grant_for(&policy, worker, &env.intent) else {
        journal::append(
            worker,
            &run_id,
            "action-refused",
            json!({ "intent": env.intent, "reason": "no action grant in scope" }),
        );
        audit(worker, &env.intent, "refused", None, None);
        return reply(
            StatusCode::FORBIDDEN,
            json!({ "status": "denied", "reason": format!("no action grant for \"{}\"", env.intent) }),
        );
    };
    let grant = grant.clone();
    journal::append(
        worker,
        &run_id,
        "action-proposed",
        json!({ "intent": env.intent, "rationale": env.rationale, "run_id": run_id }),
    );

    let (executed, denied) = gate::history(worker, &env.intent);
    let level = if grant.executor == "identity" {
        // Identity is worker-wide — always hard-gated (D10).
        "gate".to_string()
    } else if (grant.executor == "discord"
        || grant.executor == "slack"
        || grant.executor == "purpose")
        && channel_payload_trusted(&env.payload)
    {
        // Replies AND channel-purpose refinements flow without a gate in a trusted
        // channel — its participants are authorized to set the purpose (they could
        // `/purpose set` directly). Untrusted channels still gate for review.
        "auto".to_string()
    } else {
        trust::evaluate(
            worker,
            &env.intent,
            &env.payload,
            &grant.trust,
            &policy.trust,
            executed,
            denied,
        )
    };
    if level == "auto" {
        match run_executor(&grant.executor, worker, &env.intent, &env.payload, &run_id).await {
            Ok(result) => {
                journal::append(
                    worker,
                    &run_id,
                    "executed",
                    json!({ "intent": env.intent, "auto": true, "result": result }),
                );
                audit(worker, &env.intent, "auto-executed", None, Some(&result));
                reply(
                    StatusCode::OK,
                    json!({ "status": "done", "result": result }),
                )
            }
            Err(e) => {
                journal::append(
                    worker,
                    &run_id,
                    "failed",
                    json!({ "intent": env.intent, "auto": true, "error": e }),
                );
                audit(worker, &env.intent, "failed", None, None);
                // A failed side effect must not read as HTTP success: a caller
                // keying off the status code would report an unsent email as sent.
                reply(
                    StatusCode::BAD_GATEWAY,
                    json!({ "status": "error", "error": e }),
                )
            }
        }
    } else {
        let g = Gate {
            id: gate::new_id(),
            worker: worker.to_string(),
            intent: env.intent.clone(),
            executor: grant.executor.clone(),
            payload: env.payload.clone(),
            rationale: env.rationale.clone(),
            run_id: run_id.clone(),
            task_id: env.task_id.clone(),
            state: "pending".into(),
            filed_at: gate::now(),
            decided_by: None,
            decided_at: None,
            decision_note: None,
            executed_at: None,
            result: None,
            error: None,
        };
        if let Err(e) = gate::save(&g) {
            return reply(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "status": "error", "error": format!("could not file gate: {e}") }),
            );
        }
        journal::append(
            worker,
            &run_id,
            "gate-filed",
            json!({ "gate_id": g.id, "intent": env.intent, "rationale": env.rationale }),
        );
        audit(worker, &env.intent, "gated", Some(&g.id), None);
        // A held task is invisible otherwise: the room may have promised the
        // work, and the person would wait on something that hasn't been filed
        // and may never be. Say so where they asked.
        if queues_work(&grant.executor, &env.intent) {
            let prompt = env
                .payload
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = format!(
                "⏸️ Task held for approval (`{}`) — {}",
                g.id,
                crate::util::first_line(prompt)
            );
            announce_filing(
                worker,
                &crate::mind::memory::load_run_context(&run_id),
                &text,
            )
            .await;
        }
        reply(
            StatusCode::ACCEPTED,
            json!({ "status": "pending", "gate_id": g.id, "message": "held for human approval" }),
        )
    }
}

// ── approval-side execution (shared with `roster gates approve`) ─────────────

/// Execute an approved gate exactly once. Two phases: under the gate lock we
/// atomically claim a `pending`/`approved`/`failed` gate by moving it to
/// `executing` (a second approver then sees `executing` and is refused); the
/// executor — the real, non-idempotent side effect — runs with the lock
/// released; then, under the lock again, we record the terminal state.
///
/// `executing` is not retryable through this path: a gate stuck there means a
/// prior run died mid-execute, and we cannot know whether the email/PR/message
/// already went out, so we refuse rather than risk a double send.
pub async fn execute_gate(id: &str, decided_by: &str, note: Option<&str>) -> Result<Gate, String> {
    // Phase 1 — claim the gate for execution, exclusively.
    let mut g = {
        let _lock = gate::lock().map_err(|e| format!("gate lock: {e}"))?;
        let mut g = gate::load(id).ok_or_else(|| format!("no such gate {id}"))?;
        match g.state.as_str() {
            "executed" => return Err(format!("gate {id} already executed")),
            "denied" => return Err(format!("gate {id} was denied")),
            "executing" => {
                return Err(format!(
                    "gate {id} is mid-execution (or a prior run crashed while executing it) — \
                     inspect whether the action already happened before retrying"
                ))
            }
            // pending | approved | failed (a failed executor may be retried)
            _ => {}
        }
        if g.state == "pending" {
            g.state = "approved".into();
            g.decided_by = Some(decided_by.to_string());
            g.decided_at = Some(now_rfc3339());
            g.decision_note = note.map(String::from);
            gate::save(&g).map_err(|e| e.to_string())?;
            journal::append(
                &g.worker,
                &g.run_id,
                "approved",
                json!({ "gate_id": g.id, "by": decided_by, "note": note }),
            );
        }
        g.state = "executing".into();
        g.error = None;
        gate::save(&g).map_err(|e| e.to_string())?;
        g
    };

    // Phase 2 — the side effect runs without the lock, so a slow send can't
    // block other approvals; the `executing` marker guards against re-entry.
    let outcome = run_executor(&g.executor, &g.worker, &g.intent, &g.payload, &g.run_id).await;

    // Phase 3 — record the terminal state under the lock.
    let _lock = gate::lock().map_err(|e| format!("gate lock: {e}"))?;
    match outcome {
        Ok(result) => {
            g.state = "executed".into();
            g.executed_at = Some(now_rfc3339());
            g.result = Some(result.clone());
            gate::save(&g).map_err(|e| e.to_string())?;
            journal::append(
                &g.worker,
                &g.run_id,
                "executed",
                json!({ "gate_id": g.id, "intent": g.intent, "result": result }),
            );
            audit(&g.worker, &g.intent, "executed", Some(&g.id), Some(&result));
            resolve_followup(&g);
            Ok(g)
        }
        Err(e) => {
            g.state = "failed".into();
            g.error = Some(e.clone());
            gate::save(&g).map_err(|e| e.to_string())?;
            journal::append(
                &g.worker,
                &g.run_id,
                "failed",
                json!({ "gate_id": g.id, "intent": g.intent, "error": e }),
            );
            audit(&g.worker, &g.intent, "failed", Some(&g.id), None);
            // Close the loop even on failure, so the task doesn't wedge in
            // needs-review and the worker learns the action didn't happen.
            resolve_followup(&g);
            Err(e)
        }
    }
}

pub fn deny_gate(id: &str, decided_by: &str, note: Option<&str>) -> Result<Gate, String> {
    let _lock = gate::lock().map_err(|e| format!("gate lock: {e}"))?;
    let mut g = gate::load(id).ok_or_else(|| format!("no such gate {id}"))?;
    if g.is_terminal() {
        return Err(format!("gate {id} is already {}", g.state));
    }
    if g.state == "executing" {
        return Err(format!(
            "gate {id} is being executed — it can no longer be denied"
        ));
    }
    g.state = "denied".into();
    g.decided_by = Some(decided_by.to_string());
    g.decided_at = Some(now_rfc3339());
    g.decision_note = note.map(String::from);
    gate::save(&g).map_err(|e| e.to_string())?;
    journal::append(
        &g.worker,
        &g.run_id,
        "denied",
        json!({ "gate_id": g.id, "by": decided_by, "note": note }),
    );
    audit(&g.worker, &g.intent, "denied", Some(&g.id), None);
    resolve_followup(&g);
    Ok(g)
}

/// After a gate reaches a terminal state, close the loop for its originating
/// task: if all the task's gates are resolved, mark it done, and — when the
/// action opts in with `wake_on_resolve` — file a continuation task so a fresh
/// box can react to the outcome (§3.5: ephemeral boxes + async gates meet here).
fn resolve_followup(g: &Gate) {
    if g.task_id.is_empty() {
        return;
    }
    if let Some(task) = crate::work::tms::find(&g.task_id) {
        if task.state == "needs-review" && gate::pending_for_task(&task.id).is_empty() {
            let _ = crate::work::tms::finish(&task.worker, &task.id, "completed");
        }
    }

    let policy = load_action_policy();
    let wake = grant_for(&policy, &g.worker, &g.intent)
        .map(|a| a.wake_on_resolve)
        .unwrap_or(false);
    if !wake {
        return;
    }
    let short = g
        .worker
        .strip_prefix("org/")
        .unwrap_or(&g.worker)
        .to_string();
    let outcome = if g.state == "executed" {
        format!(
            "was approved and executed. Result: {}",
            g.result.clone().unwrap_or(json!(null))
        )
    } else {
        format!(
            "was denied{}",
            g.decision_note
                .as_deref()
                .map(|n| format!(" ({n})"))
                .unwrap_or_default()
        )
    };
    let prompt = format!(
        "A previous action you proposed — {} (gate {}) — {}. Decide whether any follow-up is needed; if not, you are done.",
        g.intent, g.id, outcome
    );
    let mut context = json!({ "resolved_gate": { "id": g.id, "intent": g.intent, "state": g.state, "result": g.result, "decided_by": g.decided_by, "note": g.decision_note } });
    // The continuation inherits the filing run's exposure. Its prompt embeds
    // the gate's result and decision note verbatim, and a gate proposed
    // mid-conversation carries text that may quote the room — filing that
    // clean would launder person-data into a run holding writable gated
    // clones, straight through the boundary the clean-room rule exists to
    // hold (docs/repos.md).
    if crate::mind::memory::load_run_context(&g.run_id).carries_interaction() {
        context["inbound"] = json!(true);
    }
    let _ = crate::work::tms::add(
        &short,
        crate::work::tms::Draft {
            prompt,
            created_by: "gate".into(),
            standing: "owner".into(),
            ceiling_min: 15.0,
            context,
            ..Default::default()
        },
    );
    journal::append(
        &g.worker,
        &g.run_id,
        "continuation-filed",
        json!({ "gate_id": g.id, "intent": g.intent }),
    );
}

// ── executors (trusted-side; hold real credentials the box never sees) ───────

/// Dispatch to the executor that performs an intent. New capabilities register
/// here. Executors that egress route through the gateway as the privileged
/// subject (uniform judge/inject/meter/audit); local ones act directly.
pub async fn run_executor(
    executor: &str,
    worker: &str,
    intent: &str,
    payload: &Value,
    run_id: &str,
) -> Result<Value, String> {
    match executor {
        "message-user" => exec_message_user(worker, payload).await,
        "email" => exec_email(worker, payload).await,
        "identity" => exec_identity(worker, payload),
        "purpose" => exec_purpose(payload),
        "discord" => exec_discord(worker, payload).await,
        "slack" => exec_slack(worker, payload).await,
        "term" => exec_term_send(worker, payload),
        "task" => match intent {
            "set-tasks" => exec_set_tasks(worker, payload, run_id),
            _ => exec_file_task(worker, payload, run_id).await,
        },
        "knowledge" => exec_knowledge_push(worker, run_id, payload),
        "skills" => exec_skills_push(worker, run_id, payload),
        "self" => exec_file_update(worker, payload, run_id),
        other => Err(format!("no executor \"{other}\" for intent \"{intent}\"")),
    }
}

/// `repo_push` — land the run's committed branch on a gated repo's main
/// (docs/plans/worker-environment.md). The heavy lifting — bundle
/// quarantine, validation, ff-only advance in the integration lane — lives in
/// `worker::knowledge::push`; this maps the envelope and demands a trusted
/// run. A stale or refused push comes back as the action error, in-run, so
/// the agent can rebase and try again. `connection` defaults to "knowledge"
/// so the legacy `knowledge-push` grant keeps its exact meaning.
fn exec_knowledge_push(worker: &str, run_id: &str, payload: &Value) -> Result<Value, String> {
    if run_id.is_empty() {
        return Err("repo_push needs a trusted run context".into());
    }
    let connection = payload
        .get("connection")
        .and_then(Value::as_str)
        .unwrap_or("knowledge");
    let head = payload
        .get("head")
        .and_then(Value::as_str)
        .ok_or("repo_push needs \"head\" (the commit sha to land)")?;
    let confirmed = payload.get("confirm_bulk_delete").and_then(Value::as_str) == Some("yes");
    let outcome = crate::mind::knowledge::push(worker, run_id, connection, head, confirmed)?;
    Ok(json!({
        "landed": outcome.commit,
        "files": outcome.files,
        "deletions": outcome.deletions,
    }))
}

/// `skill_push` — land the run's committed skill edits on the worker's
/// skills canonical (worker/skills.rs). Same bundle-quarantine-validate-land
/// shape as repo_push, with skills' own access rule: accepted from every run
/// kind, because skills are the worker's own truth. Validation before apply
/// keeps the index honest — malformed frontmatter is refused, not landed.
fn exec_skills_push(worker: &str, run_id: &str, payload: &Value) -> Result<Value, String> {
    if run_id.is_empty() {
        return Err("skill_push needs a trusted run context".into());
    }
    let head = payload
        .get("head")
        .and_then(Value::as_str)
        .ok_or("skill_push needs \"head\" (the commit sha to land)")?;
    let outcome = crate::mind::skills::push(worker, run_id, head)?;
    Ok(json!({
        "landed": outcome.commit,
        "files": outcome.files,
        "deletions": outcome.deletions,
    }))
}

/// Deliver a note from the worker to its lead: a Discord DM when a bot token +
/// lead id are configured, else the local inbox. The bot token stays in the
/// vault; the box never holds it.
/// `file_task` — the bridge across the memory/knowledge boundary: a run that
/// carries interaction content queues durable work instead of writing
/// records. The filed task is worker-only by construction (context: null —
/// no channel, no participants), so it runs clean-room eligible with a
/// writable knowledge mount. The prompt is the entire crossing, and the
/// participant scan polices it (docs/repos.md).
async fn exec_file_task(worker: &str, payload: &Value, run_id: &str) -> Result<Value, String> {
    if run_id.is_empty() {
        return Err("file-task needs a trusted run context".into());
    }
    let prompt = payload
        .get("prompt")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("file-task needs a non-empty \"prompt\"")?;
    let ceiling = payload
        .get("ceiling_min")
        .and_then(|v| v.as_f64())
        .unwrap_or(30.0)
        .clamp(1.0, 240.0);

    let context = crate::mind::memory::load_run_context(run_id);
    if let Err(reason) = crate::mind::boundary::check_task_prompt(&context, prompt) {
        journal::append(
            worker,
            run_id,
            "boundary-denied",
            json!({ "intent": "file-task", "reason": reason }),
        );
        return Err(reason);
    }

    // Standing inherits the room: a trusted operator's ask is owner work;
    // untrusted contexts and autonomous runs are proactive (budget-paced).
    let standing = if matches!(context.role.as_str(), "host-op" | "admin" | "trusted") {
        "owner"
    } else {
        "proactive"
    };
    let scheduled_at = payload.get("at").and_then(|v| v.as_str()).map(String::from);
    let task = crate::work::tms::add(
        crate::paths::short_worker(worker),
        crate::work::tms::Draft {
            prompt: prompt.to_string(),
            created_by: "agent".into(),
            standing: standing.into(),
            ceiling_min: ceiling,
            tags: crate::work::tms::Tags {
                provider: Some(context.provider.clone()).filter(|p| !p.is_empty()),
                // The tag is a send target, so it records the surface the ask
                // arrived on — the same precedence `notice_route` uses. The
                // logical channel names the conversation and no platform
                // accepts it: a slug handed to discord_send is not a
                // snowflake, and the task's whole delivery mandate bounces.
                channel: context
                    .surface_id
                    .clone()
                    .or_else(|| context.channel_id.clone()),
                user: context.user_id.clone(),
            },
            scheduled_at,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    journal::append(
        worker,
        run_id,
        "task-filed",
        json!({ "task_id": task.id, "prompt": prompt }),
    );
    eprintln!("file-task [{worker}] → {} ({} min)", task.id, ceiling);
    // Confirm the filing on the channel before the tool result reaches the
    // box, so the receipt precedes anything the room goes on to say about it.
    // Best-effort by construction: the task is already persisted, and a notice
    // that cannot be delivered must not turn a filed task into a failed action.
    let when = task
        .scheduled_at
        .as_deref()
        .map(|at| format!(" (starts {at})"))
        .unwrap_or_default();
    let text = format!(
        "📋 Filed task `{}`{when} — {}",
        task.id,
        crate::util::first_line(prompt)
    );
    announce_filing(worker, &context, &text).await;
    Ok(json!({ "task_id": task.id, "state": task.state }))
}

/// `term_send` — deliver results to a terminal channel: append to the
/// channel's recorded history; `roster talk` shows what arrived while the
/// operator was away. The terminal is a real reply target, not inbound-only.
fn exec_term_send(worker: &str, payload: &Value) -> Result<Value, String> {
    let channel = payload
        .get("channel_id")
        .and_then(|v| v.as_str())
        .ok_or("term-send needs a \"channel_id\"")?;
    if !channel.starts_with("term-") {
        return Err(format!(
            "term-send is for terminal channels (term-…), not \"{channel}\" — use the platform's send tool"
        ));
    }
    let text = payload
        .get("text")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or("term-send needs non-empty \"text\"")?;
    let short = crate::paths::short_worker(worker);
    crate::channel::discord::persist_message(
        channel,
        &json!({
            "ts": crate::util::now_rfc3339(),
            "author_id": short, "author": short, "role": "worker",
            "content": text, "attachments": [],
        }),
    );
    eprintln!("term-send [{worker}] → channel {channel}");
    Ok(json!({ "delivered": "terminal", "channel_id": channel }))
}

/// `file_update` — the generic check-and-set write over the channel's own
/// editable files (docs/plans/worker-environment.md). The token is a content
/// hash, so an out-of-band hand edit on the host invalidates any stale token
/// the box holds. Allowlist is server-side and deliberately short:
/// `config/channel.toml`. The schedule has set_tasks (structured, versioned)
/// and identity.md has the hard-gated identity action — this path refuses
/// both rather than offering a weaker write route.
///
/// A channel spec can only ever *narrow* the deployment's policy, which is
/// what makes this edit safe to leave ungated: validation refuses an allow
/// grant, an ungated action, or a raised trust level before anything lands.
///
/// After the write the whole config must still parse, or the edit is
/// reverted and rejected — a channel cannot break the deployment, only
/// narrow itself (fail closed, exactly like a hand edit).
fn exec_file_update(worker: &str, payload: &Value, run_id: &str) -> Result<Value, String> {
    use sha2::{Digest, Sha256};
    let hash = |bytes: &[u8]| -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        format!("{:x}", h.finalize())
    };
    let short = crate::paths::short_worker(worker);
    let rel = payload
        .get("path")
        .and_then(Value::as_str)
        .ok_or("file_update needs \"path\" (as listed under $HOME/self/)")?;
    let base_hash = payload
        .get("base_hash")
        .and_then(Value::as_str)
        .ok_or("file_update needs \"base_hash\" (sha256 of the content you read)")?;
    let content = payload
        .get("content")
        .and_then(Value::as_str)
        .ok_or("file_update needs \"content\" (the full new file)")?;
    let real =
        match rel {
            "config/channel.toml" => crate::paths::channel_spec_file(short),
            "config/worker.toml" => return Err(
                "config/worker.toml is gone — this channel's own spec is config/channel.toml, and \
                 it may only NARROW the deployment's policy (deny grants, gate actions)"
                    .into(),
            ),
            "config/identity.md" => return Err(
                "identity.md is not written this way — propose the identity action; it waits for \
                 your lead's approval"
                    .into(),
            ),
            "schedule.json" => {
                return Err("the schedule is written with set_tasks, not file_update".into())
            }
            other => {
                return Err(format!(
                    "\"{other}\" is not editable from here — editable: config/channel.toml"
                ))
            }
        };
    let _lock = crate::statefile::FileLock::acquire(&format!("selfedit-{short}"))
        .map_err(|e| format!("lock: {e}"))?;
    let current = crate::statefile::read_if_present(&real)
        .map_err(|e| format!("read {rel}: {e}"))?
        .unwrap_or_default();
    let current_hash = hash(current.as_bytes());
    if current_hash != base_hash {
        return Err(format!(
            "stale base_hash — the file changed since you read it (current sha256 {current_hash}); \
             re-read $HOME/self/{rel} and retry"
        ));
    }
    if content == current {
        return Ok(json!({ "status": "unchanged", "sha256": current_hash }));
    }
    // Validate BEFORE applying — nothing invalid ever lands
    // (docs/plans/persistence-architecture.md). Everything decidable from
    // this document alone is checked here, so the common breakage never
    // touches the deployment at all.
    let candidate_errors = crate::config::validate_channel_spec(short, content);
    if !candidate_errors.is_empty() {
        return Err(format!(
            "rejected — the edit is invalid (nothing was written):\n{}",
            candidate_errors.join("\n")
        ));
    }
    // A channel with no spec is the normal case, so the first narrowing edit
    // is also what creates the directory.
    if let Some(dir) = real.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    crate::statefile::write_atomic(&real, content.as_bytes())
        .map_err(|e| format!("write {rel}: {e}"))?;
    // Backstop for cross-file checks a single document can't decide.
    if let Err(errors) = crate::config::load() {
        let revert = crate::statefile::write_atomic(&real, current.as_bytes());
        let reverted = if revert.is_ok() {
            "reverted"
        } else {
            "REVERT FAILED — tell your lead"
        };
        return Err(format!(
            "rejected — the edit breaks the wider config ({reverted}):\n{}",
            errors.join("\n")
        ));
    }
    // History: config is a governed document surface, same engine as the
    // schedule (work/doc_repo.rs).
    if let Err(e) = crate::work::doc_repo::commit(
        short,
        crate::work::doc_repo::CONFIG,
        content,
        "file_update",
        (!run_id.is_empty()).then_some(run_id),
    ) {
        eprintln!("file-update [{worker}] history not recorded: {e}");
    }
    eprintln!("file-update [{worker}] {rel} ({} bytes)", content.len());
    Ok(json!({ "status": "ok", "sha256": hash(content.as_bytes()) }))
}

/// `set_tasks` — the agent's curation write over its own TMS partition
/// (docs/work.md): one optimistically-concurrent document
/// swap, validated host-side; a rejection tells the agent to re-read the
/// mounted view and retry.
fn exec_set_tasks(worker: &str, payload: &Value, run_id: &str) -> Result<Value, String> {
    if run_id.is_empty() {
        return Err("set-tasks needs a trusted run context".into());
    }
    let base_version = payload
        .get("base_version")
        .and_then(|v| v.as_u64())
        .ok_or("set-tasks needs \"base_version\" (read it from $HOME/self/schedule.json)")?;
    let tasks: Vec<crate::work::tms::Task> =
        serde_json::from_value(payload.get("tasks").cloned().unwrap_or_else(|| json!([])))
            .map_err(|e| format!("tasks: {e}"))?;
    let recurring: Vec<crate::work::tms::Recurring> = serde_json::from_value(
        payload
            .get("recurring")
            .cloned()
            .unwrap_or_else(|| json!([])),
    )
    .map_err(|e| format!("recurring: {e}"))?;
    let context = crate::mind::memory::load_run_context(run_id);
    let short = crate::paths::short_worker(worker);
    match crate::work::tms::set_tasks(short, base_version, tasks, recurring, &context) {
        Ok(p) => {
            journal::append(
                worker,
                run_id,
                "tasks-set",
                json!({ "version": p.version, "tasks": p.tasks.len(), "recurring": p.recurring.len() }),
            );
            Ok(json!({ "status": "ok", "version": p.version }))
        }
        Err(rej) => Err(format!(
            "set_tasks rejected: {} — re-read $HOME/self/schedule.json (now version {}) and retry",
            rej.reason, rej.current.version
        )),
    }
}

/// Post text to one surface with the deployment's bot credential for that
/// platform. The single place that turns a (provider, surface) route into a
/// send — `deliver_notice` and `message_user` both come through here, so
/// there is one answer to "how does the host speak on a platform".
async fn send_to_surface(
    worker: &str,
    provider: &str,
    surface: &str,
    thread: Option<&str>,
    text: &str,
) -> Result<(), String> {
    match provider {
        "discord" => {
            // No thread argument: a Discord thread is a channel in its own
            // right, so the surface id already names it.
            let name = channel_credential_name(worker, "discord");
            let token = crate::credential::vault::get_credential(&name)
                .and_then(|c| c.get("token").and_then(|v| v.as_str()).map(String::from))
                .ok_or_else(|| format!("no \"{name}\" credential"))?;
            crate::channel::discord::post_chunked(&token, surface, text).await?;
        }
        "slack" => {
            let name = channel_credential_name(worker, "slack");
            let token = crate::credential::vault::get_credential(&name)
                .and_then(|c| {
                    c.get("bot_token")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                })
                .ok_or_else(|| format!("no \"{name}\" credential"))?;
            crate::channel::slack::post_chunked(&token, surface, text, thread).await?;
        }
        // The terminal's own executor records the turn as it delivers it.
        "term" => {
            return exec_term_send(worker, &json!({ "channel_id": surface, "text": text }))
                .map(|_| ())
        }
        other => return Err(format!("no send path for provider \"{other}\"")),
    }
    // The listener never persists bot-authored events, so every host-side
    // send writes its own — otherwise the room's next session reads a
    // history with only one side of the conversation in it.
    persist_worker_message(surface, worker, text);
    Ok(())
}

async fn exec_message_user(worker: &str, payload: &Value) -> Result<Value, String> {
    let text = payload
        .get("text")
        .and_then(|v| v.as_str())
        .ok_or("message-user needs a \"text\" field")?;

    // A note goes to the room the run belongs to. A room that owns surfaces
    // is reachable on those and nowhere else: a fallback onto another
    // platform's lead DM would put one room's work in front of a different
    // room's mind — the one thing rooms never do (docs/security.md, P1).
    // When every surface of the room is unreachable the note waits in the
    // inbox below; a transient 503 is not a reason to change rooms.
    let routes = crate::channel::links::routes_of(crate::paths::short_worker(worker));
    for (provider, surface) in &routes {
        match send_to_surface(worker, provider, surface, None, text).await {
            Ok(()) => {
                eprintln!("message-user [{worker}] → {provider} surface {surface}");
                return Ok(json!({ "delivered": provider, "surface": surface }));
            }
            Err(e) => eprintln!("message-user: {provider} surface {surface} failed ({e})"),
        }
    }

    // Only a run with no room of its own reaches the lead directly — there
    // is no conversation it could be leaking out of.
    if routes.is_empty() {
        for platform in ["discord", "slack"] {
            let name = channel_credential_name(worker, platform);
            let Some(cred) = crate::credential::vault::get_credential(&name) else {
                continue;
            };
            let token_field = match platform {
                "slack" => "bot_token",
                _ => "token",
            };
            let token = cred.get(token_field).and_then(|v| v.as_str());
            let owner = cred
                .get("owner_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let (Some(token), Some(owner)) = (token, owner) else {
                continue;
            };
            let dm = match platform {
                "slack" => crate::channel::slack::open_dm(token, owner).await,
                _ => crate::channel::discord::open_dm(token, owner).await,
            };
            let dm = match dm {
                Ok(dm) => dm,
                Err(e) => {
                    eprintln!("message-user: {platform} open DM failed ({e})");
                    continue;
                }
            };
            match send_to_surface(worker, platform, &dm, None, text).await {
                Ok(()) => {
                    eprintln!("message-user [{worker}] → lead {platform} DM");
                    return Ok(json!({ "delivered": format!("{platform}-dm") }));
                }
                Err(e) => eprintln!("message-user: {platform} DM post failed ({e})"),
            }
        }
    }

    let path = paths::messages_log();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(
            f,
            "{}",
            json!({ "ts": now_rfc3339(), "worker": worker, "text": text })
        );
    }
    eprintln!("message-user [{worker}]: {text}");
    Ok(json!({ "delivered": "inbox" }))
}

/// Record the worker's own outbound message in the channel's history, so a
/// later session's first-turn history block (and $HOME/channel) carries both
/// sides of the conversation. The listener never persists bot-authored
/// events, so this is the single writer for the worker's side — no
/// duplication, live or via catch-up.
fn persist_worker_message(channel: &str, worker: &str, text: &str) {
    let short = crate::paths::short_worker(worker);
    crate::channel::discord::persist_message(
        channel,
        &json!({
            "ts": now_rfc3339(),
            "author_id": short, "author": short, "role": "worker",
            "content": text, "attachments": [],
        }),
    );
}

/// Post a message to a Discord channel (the worker's reply). Trusted-side; the
/// bot token comes from the vault, never the box.
/// Post a system courtesy notice (e.g. "your task failed") to a chat channel
/// using the worker's own bot credential — the trusted side speaking directly,
/// not a gated action. Best-effort: a missing credential or send error is
/// logged, since the notice is itself a courtesy and must never wedge dispatch.
pub async fn deliver_notice(
    provider: &str,
    channel: &str,
    thread: Option<&str>,
    worker: &str,
    text: &str,
) {
    // term/talk surfaces failures in the session itself; nothing to post.
    if provider == "term" {
        return;
    }
    if let Err(e) = send_to_surface(worker, provider, channel, thread, text).await {
        eprintln!("notice to {provider} channel {channel} not delivered: {e}");
    }
}

/// Where a host-side notice lands for a run: the surface the person is
/// actually looking at — a thread, a linked surface — not the logical channel
/// that owns the history. `None` when nobody is watching: a queued task or a
/// recurrence carries no provider, and there is no conversation to interrupt.
fn notice_route(
    context: &crate::mind::memory::RunContext,
) -> Option<(String, String, Option<String>)> {
    if context.provider.is_empty() {
        return None;
    }
    let target = context
        .surface_id
        .clone()
        .or_else(|| context.channel_id.clone())?;
    Some((context.provider.clone(), target, context.thread_ts.clone()))
}

/// Does this envelope queue durable work? Mirrors the executor dispatch in
/// `run_executor` — the "task" executor is `file-task` for every intent but
/// `set-tasks`, which reshapes an existing list rather than promising new work.
fn queues_work(executor: &str, intent: &str) -> bool {
    executor == "task" && intent != "set-tasks"
}

/// Say on the channel that work was queued, from the trusted side. The room's
/// own reply is a claim — the model can promise a task and file none, or file
/// one and never mention it. This message is emitted by the code that did the
/// filing, so its presence is evidence the task exists.
async fn announce_filing(worker: &str, context: &crate::mind::memory::RunContext, text: &str) {
    let Some((provider, channel, thread)) = notice_route(context) else {
        return;
    };
    deliver_notice(&provider, &channel, thread.as_deref(), worker, text).await;
}

async fn exec_discord(worker: &str, payload: &Value) -> Result<Value, String> {
    let channel = payload
        .get("channel_id")
        .and_then(|v| v.as_str())
        .ok_or("discord-send needs a \"channel_id\"")?;
    let text = payload
        .get("text")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or("discord-send needs non-empty \"text\"")?;
    let name = channel_credential_name(worker, "discord");
    let cred = crate::credential::vault::get_credential(&name)
        .ok_or_else(|| format!("no \"{name}\" credential — run: roster connection add discord"))?;
    let token = cred
        .get("token")
        .and_then(|v| v.as_str())
        .ok_or("discord credential has no token")?;
    let id = crate::channel::discord::post_chunked(token, channel, text).await?;
    persist_worker_message(channel, worker, text);
    eprintln!("discord [{worker}] → channel {channel}");
    Ok(json!({ "sent": true, "channel_id": channel, "message_id": id }))
}

/// The worker's Slack credential: its `[channels] slack` binding from live
/// config, falling back to a credential literally named "slack".
/// The vault credential behind this worker's channel binding for a platform
/// ([channels] in its worker.toml, via the listener plan), falling back to
/// the platform's default name for deployments with no binding.
/// Which vault credential speaks on a platform. One deployment is one
/// identity, so there is one bot per platform — the caller's channel does not
/// enter into it (docs/plans/one-identity-one-room.md).
fn channel_credential_name(_worker: &str, platform: &str) -> String {
    crate::config::snapshot()
        .ok()
        .and_then(|c| {
            c.listeners
                .iter()
                .find(|(_, p, _)| *p == platform)
                .map(|(_, _, credential)| credential.clone())
        })
        .unwrap_or_else(|| platform.to_string())
}

async fn exec_slack(worker: &str, payload: &Value) -> Result<Value, String> {
    let channel = payload
        .get("channel_id")
        .and_then(|v| v.as_str())
        .ok_or("slack-send needs a \"channel_id\"")?;
    let text = payload
        .get("text")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or("slack-send needs non-empty \"text\"")?;
    let thread_ts = payload
        .get("thread_ts")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let name = channel_credential_name(worker, "slack");
    let cred = crate::credential::vault::get_credential(&name)
        .ok_or_else(|| format!("no \"{name}\" credential — run: roster connection add slack"))?;
    let token = cred
        .get("bot_token")
        .and_then(|v| v.as_str())
        .ok_or("slack credential has no bot_token")?;
    let ts = crate::channel::slack::post_chunked(token, channel, text, thread_ts).await?;
    persist_worker_message(channel, worker, text);
    eprintln!("slack [{worker}] → channel {channel}");
    Ok(json!({ "sent": true, "channel_id": channel, "message_ts": ts }))
}

/// Send an email. If an SMTP credential is configured in the vault
/// (`roster connect smtp`), deliver for real over TLS; otherwise fall back to a
/// local sink so the gate→approve→execute→audit path still works offline. Either
/// way the box never holds the credential — this runs trusted-side, post-gate.
async fn exec_email(worker: &str, payload: &Value) -> Result<Value, String> {
    let to: Vec<String> = payload
        .get("to")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .ok_or("email needs a non-empty \"to\" array")?;
    let subject = payload
        .get("subject")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let body = payload.get("body").and_then(|v| v.as_str()).unwrap_or("");

    if let Some(cfg) = smtp_config() {
        let status = crate::action::smtp::send(&cfg, &to, subject, body)
            .await
            .map_err(|e| format!("smtp send failed: {e}"))?;
        eprintln!("email [{worker}] → {to:?} via {}: {subject}", cfg.host);
        return Ok(
            json!({ "delivered": "smtp", "provider": cfg.host, "to": to, "status": status }),
        );
    }

    // No SMTP configured: fail loudly so an email is never silently dropped. The
    // local sink (a file, no real send) is opt-in for offline testing only.
    if std::env::var("ROSTER_EMAIL_SINK").is_err() {
        return Err("email not sent: no SMTP configured — run `roster connection add smtp` (e.g. your Mailgun SMTP creds)".into());
    }
    let dir = paths::outbox_dir();
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(format!(
        "{}-{}.json",
        now_rfc3339().replace(':', "-"),
        worker.replace('/', "_")
    ));
    let rendered = json!({ "from": worker, "to": to, "subject": subject, "body": body });
    std::fs::write(
        &file,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&rendered).unwrap_or_default()
        ),
    )
    .map_err(|e| e.to_string())?;
    eprintln!(
        "email [{worker}] → {to:?}: {subject} (ROSTER_EMAIL_SINK — wrote local sink, NOT sent)"
    );
    Ok(json!({ "delivered": "local-sink", "to": to, "file": file.display().to_string() }))
}

/// SMTP settings from the vault (`~/.roster/vault/smtp.json`), if present.
fn smtp_config() -> Option<crate::action::smtp::SmtpConfig> {
    let c = crate::credential::vault::get_credential("smtp")?;
    Some(crate::action::smtp::SmtpConfig {
        host: c.get("host")?.as_str()?.to_string(),
        port: c.get("port").and_then(|v| v.as_u64()).unwrap_or(465) as u16,
        user: c.get("user")?.as_str()?.to_string(),
        pass: c.get("pass")?.as_str()?.to_string(),
        from: c.get("from")?.as_str()?.to_string(),
    })
}

/// Overwrite a worker's identity, only after an admin approved the exact text
/// (D10). Trusted-side; the box never writes here (its repo mount is read-only).
fn exec_identity(worker: &str, payload: &Value) -> Result<Value, String> {
    let content = payload
        .get("identity")
        .or_else(|| payload.get("charter"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or("identity-edit needs a non-empty \"identity\" field")?;
    let path = crate::run::boxed::identity_path();
    let dir = path.parent().ok_or("bad identity path")?;
    if !dir.exists() {
        return Err(format!("no config directory {}", dir.display()));
    }
    write_atomic(&path, content)?;
    eprintln!(
        "identity [{worker}] updated ({} bytes)",
        content.trim().len()
    );
    Ok(json!({ "written": path.display().to_string(), "bytes": content.trim().len() }))
}

/// Overwrite a channel's purpose (channels/<id>/purpose.md), post-approval (D10).
fn exec_purpose(payload: &Value) -> Result<Value, String> {
    let channel = payload
        .get("channel_id")
        .and_then(|v| v.as_str())
        .ok_or("purpose-edit needs a \"channel_id\"")?;
    let content = payload
        .get("purpose")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or("purpose-edit needs a non-empty \"purpose\" field")?;
    let path = crate::channel::discord::purpose_path(channel);
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    write_atomic(&path, content)?;
    eprintln!(
        "purpose [{channel}] updated ({} bytes)",
        content.trim().len()
    );
    Ok(json!({ "written": path.display().to_string(), "channel_id": channel }))
}

fn write_atomic(path: &std::path::Path, content: &str) -> Result<(), String> {
    let tmp = path.with_extension("md.tmp");
    std::fs::write(&tmp, format!("{}\n", content.trim())).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

/// A current-vs-proposed unified diff of a file (for `gates show` on an
/// identity/purpose gate — the reviewer sees exactly what would change).
pub fn identity_diff(_worker: &str, proposed: &str) -> Option<String> {
    file_diff(&crate::run::boxed::identity_path(), proposed)
}

pub fn purpose_diff(channel_id: &str, proposed: &str) -> Option<String> {
    file_diff(&crate::channel::discord::purpose_path(channel_id), proposed)
}

fn file_diff(current: &std::path::Path, proposed: &str) -> Option<String> {
    let current_arg = if current.exists() {
        current.to_path_buf()
    } else {
        std::path::PathBuf::from("/dev/null")
    };
    let tmp = std::env::temp_dir().join(format!("roster-charter-{}.md", std::process::id()));
    std::fs::write(&tmp, format!("{}\n", proposed.trim())).ok()?;
    let out = std::process::Command::new("git")
        .args(["diff", "--no-index", "--"])
        .arg(&current_arg)
        .arg(&tmp)
        .output()
        .ok()?;
    let _ = std::fs::remove_file(&tmp);
    let diff = String::from_utf8_lossy(&out.stdout).to_string();
    if diff.trim().is_empty() {
        None
    } else {
        Some(diff)
    }
}

// ── audit ────────────────────────────────────────────────────────────────────

/// Append an action decision to the shared audit log, alongside egress decisions.
fn audit(
    worker: &str,
    intent: &str,
    disposition: &str,
    gate_id: Option<&str>,
    result: Option<&Value>,
) {
    // A random id, not a per-process counter: a counter restarts at 0 every boot
    // and collides with earlier ids in this append-only log.
    let rec = json!({
        "decision_id": format!("act-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        "ts": now_rfc3339(),
        "kind": "action",
        "worker": worker,
        "intent": intent,
        "disposition": disposition,
        "gate_id": gate_id,
        "result": result,
    });
    let path = paths::decisions_log();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{rec}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox() -> (std::sync::MutexGuard<'static, ()>, tempfile::TempDir) {
        let guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());
        // A minimal deployment that config::load() accepts: no worker specs
        // (they are a hard error now), one deployment-wide action for the
        // narrowing checks to measure a channel's against.
        std::fs::create_dir_all(crate::paths::config_root()).unwrap();
        std::fs::write(
            crate::paths::org_file(),
            "[[action]]\nname = \"message-user\"\nexecutor = \"message-user\"\ntrust = \"auto\"\n",
        )
        .unwrap();
        (guard, dir)
    }

    fn sha(s: &str) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(s.as_bytes());
        format!("{:x}", h.finalize())
    }

    /// The bug this guards: a Discord room's daily monitor was delivered
    /// into an unlinked Slack DM because Discord answered one 503 and
    /// `message_user` fell through to the lead's next platform. A note goes
    /// to the room the run belongs to; when that room cannot be reached the
    /// note waits in the inbox, because a transient failure is not a reason
    /// to change rooms.
    #[tokio::test]
    async fn message_user_stays_in_its_own_room() {
        let _sb = sandbox();
        // A lead DM on Slack is reachable and has a credential — the exact
        // shape that used to capture another room's work.
        std::fs::create_dir_all(crate::credential::vault::vault_dir()).unwrap();
        std::fs::write(
            crate::credential::vault::vault_dir().join("slack.json"),
            json!({ "bot_token": "xoxb-test", "owner_id": "U0LEAD" }).to_string(),
        )
        .unwrap();

        // A terminal room: local delivery, so the happy path needs no network.
        let out = exec_message_user("org/term-manas", &json!({ "text": "the monitor ran" }))
            .await
            .unwrap();
        assert_eq!(out["delivered"], "term");
        let history =
            std::fs::read_to_string(crate::paths::channel_dir("term-manas").join("messages.jsonl"))
                .unwrap();
        assert!(history.contains("the monitor ran"));

        // A Discord room with no usable credential: the note lands in the
        // inbox, and the reachable Slack DM is not consulted at all.
        crate::channel::discord::write_channel_meta(
            "1525",
            &json!({ "platform": "discord", "class": "dm", "name": "DM with lead" }),
        );
        crate::channel::links::link("discord-dm-lead", &["1525".to_string()]).unwrap();
        let out = exec_message_user("org/discord-dm-lead", &json!({ "text": "and again" }))
            .await
            .unwrap();
        assert_eq!(out["delivered"], "inbox");
        assert!(std::fs::read_to_string(paths::messages_log())
            .unwrap()
            .contains("and again"));
    }

    #[test]
    fn channel_credential_resolves_the_deployments_bot() {
        let _sb = sandbox();
        std::fs::create_dir_all(crate::paths::connections_dir()).unwrap();
        std::fs::write(
            crate::paths::connections_dir().join("discord-dobby.toml"),
            "provider = \"discord\"\nenv = \"DISCORD_TOKEN\"\nhosts = [\"discord.com\"]\nlisten = true\n",
        )
        .unwrap();
        assert_eq!(
            channel_credential_name("org/dobby", "discord"),
            "discord-dobby"
        );
        // No binding for the platform: the platform's default name.
        assert_eq!(channel_credential_name("org/dobby", "slack"), "slack");
    }

    /// The edit must land in the file the loader reads. It wrote
    /// `config/worker.toml` for a release after the loader stopped reading it:
    /// every check below still passed, and none of it did anything.
    #[test]
    fn file_update_writes_the_spec_the_loader_reads() {
        let _sb = sandbox();
        let path = crate::paths::channel_spec_file("dobby");
        let base = "slug = \"dobby\"\n";

        // A channel with no spec is the normal case, so the first edit also
        // creates the directory. Empty content hashes to sha("").
        let ok = exec_file_update(
            "org/dobby",
            &json!({ "path": "config/channel.toml", "base_hash": sha(""), "content": base }),
            "",
        )
        .unwrap();
        assert_eq!(ok["status"], "ok");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), base);
        assert!(
            crate::config::load().is_ok_and(|c| c.workers.contains(&"dobby".to_string())),
            "the spec must be visible to the loader — that is the whole point"
        );

        // A stale hash is a clean conflict, not a write.
        let err = exec_file_update(
            "org/dobby",
            &json!({ "path": "config/channel.toml", "base_hash": sha(""), "content": "clobber\n" }),
            "",
        )
        .unwrap_err();
        assert!(err.contains("stale base_hash"), "{err}");

        // An invalid edit is refused BEFORE the write — nothing lands, so
        // there is nothing to revert (validate-first, persistence plan).
        let err = exec_file_update(
            "org/dobby",
            &json!({ "path": "config/channel.toml", "base_hash": sha(base),
                     "content": "not = valid = toml\n" }),
            "",
        )
        .unwrap_err();
        assert!(err.contains("nothing was written"), "{err}");

        // A channel spec may only NARROW. Each of these would widen it, and
        // the flipped rule order means a widening rule would actually win.
        for (content, hint) in [
            (
                "slug = \"dobby\"\n[[grant]]\nname = \"anything\"\nverdict = \"allow\"\n",
                "only narrow",
            ),
            (
                "slug = \"dobby\"\n[[action]]\nname = \"repo-push\"\nexecutor = \"repo-push\"\n",
                "never grant one",
            ),
            (
                "slug = \"dobby\"\n[[trust]]\nintent = \"message-user\"\nlevel = \"auto\"\n",
                "must be \"gate\"",
            ),
        ] {
            let err = exec_file_update(
                "org/dobby",
                &json!({ "path": "config/channel.toml", "base_hash": sha(base), "content": content }),
                "",
            )
            .unwrap_err();
            assert!(err.contains(hint), "{content}: {err}");
        }

        // Narrowing the deployment's own action is allowed.
        let tighter =
            "slug = \"dobby\"\n[[action]]\nname = \"message-user\"\nexecutor = \"message-user\"\ntrust = \"gate\"\n";
        exec_file_update(
            "org/dobby",
            &json!({ "path": "config/channel.toml", "base_hash": sha(base), "content": tighter }),
            "",
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), tighter);

        // Paths with their own write channels are refused by name.
        for (p, hint) in [
            ("config/identity.md", "identity"),
            ("schedule.json", "set_tasks"),
            ("config/worker.toml", "config/channel.toml"),
            ("journal/journal.jsonl", "not editable from here"),
        ] {
            let err = exec_file_update(
                "org/dobby",
                &json!({ "path": p, "base_hash": "x", "content": "y" }),
                "",
            )
            .unwrap_err();
            assert!(err.contains(hint), "{p}: {err}");
        }
    }

    /// A Discord REST stand-in that keeps every message body it is handed.
    async fn mock_discord(posted: std::sync::Arc<std::sync::Mutex<Vec<String>>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let seen = posted.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    // Header terminator then the declared body: these requests
                    // are small, but the body can trail the first segment.
                    loop {
                        let text = String::from_utf8_lossy(&buf).to_string();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let want: usize = head
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse().ok())
                                })
                                .unwrap_or(0);
                            if body.len() >= want {
                                if !head.contains("/typing") {
                                    seen.lock().unwrap().push(body.to_string());
                                }
                                break;
                            }
                        }
                        match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        }
                    }
                    let body = r#"{"id":"123"}"#;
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

    /// The receipt is the point: the room can promise work and file none, so
    /// the confirmation has to come from the code that did the filing. Assert
    /// it reaches the surface the person is looking at, carries the id the
    /// task actually got, and lands on the channel's record.
    #[tokio::test]
    async fn filing_a_task_in_an_interaction_announces_it_host_side() {
        let _sb = sandbox();
        let posted = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let base = mock_discord(posted.clone()).await;
        std::env::set_var("DISCORD_API_BASE", &base);
        std::fs::create_dir_all(crate::paths::vault_dir()).unwrap();
        std::fs::write(
            crate::paths::vault_dir().join("discord.json"),
            r#"{"token":"bot-tok"}"#,
        )
        .unwrap();

        // A live turn: the logical channel owns the history, the surface is
        // the thread the message actually arrived on.
        let context = crate::mind::memory::RunContext {
            provider: "discord".into(),
            channel_id: Some("chan-1".into()),
            surface_id: Some("thread-9".into()),
            user_id: Some("u-1".into()),
            role: "trusted".into(),
            ..Default::default()
        };
        crate::mind::memory::save_run_context("run-1", &context).unwrap();

        let out = exec_file_task(
            "org/dobby",
            &json!({ "prompt": "draft the Q3 summary" }),
            "run-1",
        )
        .await
        .unwrap();
        let task_id = out["task_id"].as_str().unwrap();

        let sent = posted.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "expected exactly one notice: {sent:?}");
        let content = serde_json::from_str::<Value>(&sent[0]).unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(content.contains(task_id), "{content}");
        assert!(content.contains("draft the Q3 summary"), "{content}");
        // Recorded as the worker's own turn, so the next session's history
        // shows it said this.
        let logged = crate::channel::discord::recent_messages("thread-9", 10);
        assert!(
            logged
                .iter()
                .any(|m| m["content"].as_str() == Some(&content)),
            "notice missing from the channel record: {logged:?}"
        );
    }

    /// The filed task's route is what the run's briefing prints as "channel
    /// id exactly", and what the host's failure notice posts to. Both are
    /// platform calls, so the tag has to be the surface: a logical slug like
    /// `discord-dm-someone` is not a snowflake, and Discord refuses it.
    #[tokio::test]
    async fn a_filed_task_routes_to_the_surface_not_the_logical_channel() {
        let _sb = sandbox();
        // No credential and no API base: the receipt cannot be delivered,
        // which is best-effort by construction and not what this asserts.
        let context = crate::mind::memory::RunContext {
            provider: "discord".into(),
            channel_id: Some("discord-dm-someone".into()),
            surface_id: Some("1525169793739653291".into()),
            user_id: Some("u-1".into()),
            role: "trusted".into(),
            ..Default::default()
        };
        crate::mind::memory::save_run_context("run-1", &context).unwrap();

        let out = exec_file_task("org/dobby", &json!({ "prompt": "dig into it" }), "run-1")
            .await
            .unwrap();
        let task = crate::work::tms::find(out["task_id"].as_str().unwrap()).unwrap();
        assert_eq!(task.tags.provider.as_deref(), Some("discord"));
        assert_eq!(task.tags.channel.as_deref(), Some("1525169793739653291"));

        // Records predating the surface/channel split carry the surface in
        // `channel_id`; it is still the right target.
        let legacy = crate::mind::memory::RunContext {
            provider: "discord".into(),
            channel_id: Some("1451".into()),
            role: "trusted".into(),
            ..Default::default()
        };
        crate::mind::memory::save_run_context("run-2", &legacy).unwrap();
        let out = exec_file_task("org/dobby", &json!({ "prompt": "and this" }), "run-2")
            .await
            .unwrap();
        let task = crate::work::tms::find(out["task_id"].as_str().unwrap()).unwrap();
        assert_eq!(task.tags.channel.as_deref(), Some("1451"));
    }

    /// A queued task run has nobody waiting on a channel — no provider, no
    /// route, and nothing to interrupt.
    #[test]
    fn a_clean_run_has_no_one_to_announce_to() {
        let clean = crate::mind::memory::RunContext::default();
        assert!(notice_route(&clean).is_none());

        // Older records predate the surface/channel split: there the channel
        // id IS the surface, and it is still a valid reply target.
        let legacy = crate::mind::memory::RunContext {
            provider: "slack".into(),
            channel_id: Some("C1".into()),
            ..Default::default()
        };
        assert_eq!(
            notice_route(&legacy),
            Some(("slack".into(), "C1".into(), None))
        );

        // Reshaping an existing list promises nothing new; filing does.
        assert!(queues_work("task", "file-task"));
        assert!(!queues_work("task", "set-tasks"));
        assert!(!queues_work("discord", "discord-send"));
    }

    /// A held task is the worse silence: the room may have promised the work,
    /// and without this the person waits on something that was never filed and
    /// may never be.
    #[tokio::test]
    async fn a_gated_filing_says_so_on_the_channel() {
        let _sb = sandbox();
        std::fs::write(
            crate::paths::org_file(),
            "[[action]]\nname = \"file-task\"\nexecutor = \"task\"\ntrust = \"gate\"\n",
        )
        .unwrap();
        let posted = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let base = mock_discord(posted.clone()).await;
        std::env::set_var("DISCORD_API_BASE", &base);
        std::fs::create_dir_all(crate::paths::vault_dir()).unwrap();
        std::fs::write(
            crate::paths::vault_dir().join("discord.json"),
            r#"{"token":"bot-tok"}"#,
        )
        .unwrap();

        let context = crate::mind::memory::RunContext {
            provider: "discord".into(),
            channel_id: Some("chan-2".into()),
            surface_id: Some("chan-2".into()),
            user_id: Some("u-1".into()),
            ..Default::default()
        };
        crate::mind::memory::save_run_context("run-2", &context).unwrap();

        let body = json!({
            "intent": "file-task",
            "payload": { "prompt": "audit the vendor list" },
            "rationale": "asked in channel",
        })
        .to_string();
        let resp = submit("org/dobby", "run-2", body.as_bytes()).await;
        assert_eq!(resp.status(), StatusCode::ACCEPTED);

        let sent = posted.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "expected exactly one notice: {sent:?}");
        let content = serde_json::from_str::<Value>(&sent[0]).unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(content.contains("held for approval"), "{content}");
        assert!(content.contains("audit the vendor list"), "{content}");
        // The gate it names is the one a reviewer will act on.
        let gate_id = crate::action::gate::for_worker("org/dobby")[0].id.clone();
        assert!(content.contains(&gate_id), "{content} / {gate_id}");
    }
}
