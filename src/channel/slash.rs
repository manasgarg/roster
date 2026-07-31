//! The slash-command surface — the same admin commands on every conversation
//! channel. Discord parses an interaction into a `SlashCall`; the terminal
//! parses a typed `/…` line. Execution and wording live here once, so the
//! surfaces cannot drift. Discord's registration (`discord::command_defs`)
//! mirrors the grammar table below.

use super::discord::{purpose_path, set_channel_mode, set_channel_trust};
use crate::mind::memory::RunContext;
use std::collections::HashMap;

pub struct SlashCall {
    pub cmd: String,
    pub sub: String,
    pub args: HashMap<String, String>,
}

impl SlashCall {
    fn arg(&self, name: &str) -> String {
        self.args.get(name).cloned().unwrap_or_default()
    }
}

/// The grammar: command, subcommand, named args in positional order (the last
/// one swallows the rest of the line), and what it does. `/help` and the
/// terminal parser both derive from this table.
const GRAMMAR: &[(&str, &str, &[&str], &str)] = &[
    ("help", "", &[], "these commands"),
    ("approvals", "ls", &[], "what is pending your approval"),
    (
        "approvals",
        "show",
        &["id"],
        "the exact action that would run",
    ),
    ("approvals", "approve", &["id"], "approve and execute"),
    ("approvals", "deny", &["id"], "record the refusal"),
    ("task", "ls", &[], "tasks, newest first"),
    ("task", "add", &["prompt"], "file a task for this room"),
    ("task", "show", &["id"], "one task: state, gates, prompt"),
    (
        "task",
        "requeue",
        &["id"],
        "put a stuck task back to waiting",
    ),
    ("runs", "ls", &[], "this room's recent sessions"),
    ("runs", "show", &["run"], "one session's record"),
    ("channel", "show", &[], "this channel's settings"),
    ("channel", "trust", &[], "participants here may administer"),
    (
        "channel",
        "untrust",
        &[],
        "participants here are content-only",
    ),
    (
        "channel",
        "mode",
        &["mode"],
        "all = every message, mention = only when @mentioned",
    ),
    ("purpose", "show", &[], "this channel's purpose"),
    ("purpose", "set", &["text"], "set this channel's purpose"),
    ("status", "", &[], "this room at a glance: tasks, approvals"),
    ("actions", "", &[], "per-action trust and earned history"),
    ("identity", "show", &[], "this deployment's fixed identity"),
];

fn usage(cmd: &str, sub: &str, args: &[&str]) -> String {
    let mut s = format!("/{cmd}");
    if !sub.is_empty() {
        s.push(' ');
        s.push_str(sub);
    }
    for a in args {
        s.push_str(&format!(" <{a}>"));
    }
    s
}

pub fn help() -> String {
    let rows: Vec<(String, &str)> = GRAMMAR
        .iter()
        .map(|(cmd, sub, args, what)| (usage(cmd, sub, args), *what))
        .collect();
    let width = rows.iter().map(|(u, _)| u.len()).max().unwrap_or(0);
    rows.iter()
        .map(|(u, what)| format!("{u:<width$}  {what}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Old command names that keep working (muscle memory, saved snippets). The
/// mechanism is still the gate; "approvals" is the same desk from the human
/// seat, so the alias maps one to the other.
fn canonical(cmd: &str) -> &str {
    match cmd {
        "gates" => "approvals",
        "queue" => "task",
        "worker" => "status",
        other => other,
    }
}

/// Parse a typed `/command …` line against the grammar.
pub fn parse(line: &str) -> Result<SlashCall, String> {
    let mut tokens = line.trim().trim_start_matches('/').split_whitespace();
    let Some(cmd) = tokens.next() else {
        return Err("Empty command — /help lists them.".into());
    };
    let cmd = canonical(cmd);
    let rows: Vec<&(&str, &str, &[&str], &str)> = GRAMMAR.iter().filter(|r| r.0 == cmd).collect();
    if rows.is_empty() {
        return Err(format!("Unknown command /{cmd} — /help lists them."));
    }
    let sub = if rows[0].1.is_empty() {
        String::new()
    } else {
        tokens.next().unwrap_or_default().to_string()
    };
    let Some((_, _, names, _)) = rows.iter().find(|r| r.1 == sub) else {
        let subs: Vec<&str> = rows.iter().map(|r| r.1).collect();
        return Err(format!("Usage: /{cmd} {}", subs.join("|")));
    };
    let mut args = HashMap::new();
    for (i, name) in names.iter().enumerate() {
        let value = if i + 1 == names.len() {
            tokens.by_ref().collect::<Vec<_>>().join(" ")
        } else {
            tokens.next().unwrap_or_default().to_string()
        };
        if value.is_empty() {
            return Err(format!("Usage: {}", usage(cmd, &sub, names)));
        }
        args.insert(name.to_string(), value);
    }
    Ok(SlashCall {
        cmd: cmd.to_string(),
        sub,
        args,
    })
}

/// Tab completion for a partial `/…` line with the cursor at `pos`. The slot
/// under the cursor decides what completes: slot 0 the command, slot 1 the
/// subcommand, later slots the argument's values — live ids read from the
/// same stores the commands answer from. Returns (replace-from, candidates).
pub fn complete(line: &str, pos: usize, worker: &str) -> (usize, Vec<String>) {
    let head = &line[..pos.min(line.len())];
    let indent = head.len() - head.trim_start().len();
    if !head[indent..].starts_with('/') {
        return (pos, Vec::new());
    }

    // Token starts, as byte offsets into `head`.
    let bytes = head.as_bytes();
    let mut tokens: Vec<(usize, &str)> = Vec::new();
    let mut i = indent;
    while i < head.len() {
        while i < head.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < head.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if start < i {
            tokens.push((start, &head[start..i]));
        }
    }

    // At a space the operator starts the next slot; otherwise the last token
    // is the partial word being completed.
    let (slot, prefix, from) = if head.ends_with(|c: char| c.is_ascii_whitespace()) {
        (tokens.len(), "", pos)
    } else {
        let (at, tok) = *tokens.last().expect("head starts with /");
        (tokens.len() - 1, tok, at)
    };

    let finish = |mut v: Vec<String>| -> (usize, Vec<String>) {
        v.retain(|c| c.starts_with(prefix));
        v.sort();
        v.dedup();
        (from, v)
    };

    match slot {
        0 => finish(GRAMMAR.iter().map(|r| format!("/{}", r.0)).collect()),
        1 => {
            let cmd = canonical(tokens[0].1.trim_start_matches('/'));
            finish(
                GRAMMAR
                    .iter()
                    .filter(|r| r.0 == cmd && !r.1.is_empty())
                    .map(|r| r.1.to_string())
                    .collect(),
            )
        }
        n => {
            let cmd = canonical(tokens[0].1.trim_start_matches('/'));
            let sub = tokens.get(1).map(|t| t.1).unwrap_or("");
            let Some(row) = GRAMMAR.iter().find(|r| r.0 == cmd && r.1 == sub) else {
                return (pos, Vec::new());
            };
            let Some(arg) = row.2.get(n - 2) else {
                return (pos, Vec::new());
            };
            finish(arg_values(cmd, sub, arg, worker))
        }
    }
}

/// Live values for an argument slot. Reading the stores on every TAB is fine
/// at interactive cadence.
fn arg_values(cmd: &str, sub: &str, arg: &str, worker: &str) -> Vec<String> {
    let strs = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
    match (cmd, sub, arg) {
        ("approvals", "show", "id") => crate::action::gate::for_worker(worker)
            .into_iter()
            .map(|g| g.id)
            .collect(),
        ("approvals", _, "id") => crate::action::gate::for_worker(worker)
            .into_iter()
            .filter(|g| g.state == "pending")
            .map(|g| g.id)
            .collect(),
        ("task", _, "id") => {
            let mut tasks: Vec<_> = crate::work::tms::list_all()
                .into_iter()
                .filter(|task| task.worker == worker)
                .collect();
            tasks.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            tasks.into_iter().take(25).map(|t| t.id).collect()
        }
        ("runs", "show", "run") => crate::run::runlog::list()
            .into_iter()
            .filter(|run| run.worker == worker)
            .take(25)
            .map(|r| r.id)
            .collect(),
        ("channel", "mode", _) => strs(&["all", "mention"]),
        _ => Vec::new(),
    }
}

fn gate_for_channel(worker: &str, id: &str) -> Result<crate::action::gate::Gate, String> {
    let gates = crate::action::gate::for_worker(worker);
    let full = crate::util::resolve_prefix("gate", id, gates.iter().map(|gate| gate.id.as_str()))
        .map_err(|error| error.to_string())?;
    gates
        .into_iter()
        .find(|gate| gate.id == full)
        .ok_or_else(|| format!("no such gate {id}"))
}

fn task_for_channel(worker: &str, id: &str) -> Result<crate::work::tms::Task, String> {
    let tasks: Vec<_> = crate::work::tms::list_all()
        .into_iter()
        .filter(|task| task.worker == worker)
        .collect();
    match crate::util::resolve_prefix("task", id, tasks.iter().map(|task| task.id.as_str())) {
        Ok(full) => Ok(tasks
            .into_iter()
            .find(|task| task.id == full)
            .expect("resolved task exists")),
        Err(error) => crate::work::tms::find(id)
            .filter(|task| task.worker == worker)
            .ok_or_else(|| error.to_string()),
    }
}

fn run_for_channel(worker: &str, id: &str) -> Result<crate::run::runlog::RunSummary, String> {
    let runs: Vec<_> = crate::run::runlog::list()
        .into_iter()
        .filter(|run| run.worker == worker)
        .collect();
    let full = crate::util::resolve_prefix("run", id, runs.iter().map(|run| run.id.as_str()))
        .map_err(|error| error.to_string())?;
    runs.into_iter()
        .find(|run| run.id == full)
        .ok_or_else(|| format!("no such run {id}"))
}

fn role_rank(role: &str) -> u8 {
    match role {
        "host-op" | "admin" => 2,
        "trusted" => 1,
        _ => 0,
    }
}

/// Execute one command. `caller` is the attribution recorded on decisions,
/// already provider-qualified ("discord:jane", "term:manas").
pub async fn run(
    worker: &str,
    call: &SlashCall,
    channel_id: &str,
    memory_context: &RunContext,
    role: &str,
    caller: &str,
) -> String {
    let rank = role_rank(role);
    let denied = |need: &str| format!("Not permitted — {need} only (you are {role}).");

    match (canonical(call.cmd.as_str()), call.sub.as_str()) {
        ("help", _) => format!("Commands:\n{}", help()),
        ("approvals", "ls") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            let g: Vec<_> = crate::action::gate::for_worker(worker)
                .into_iter()
                .filter(|gate| gate.state == "pending")
                .collect();
            if g.is_empty() {
                "Nothing pending your approval.".into()
            } else {
                let lines: Vec<String> = g
                    .iter()
                    .map(|x| format!("• `{}` {} ({})", x.id, x.intent, x.worker))
                    .collect();
                format!("Pending your approval:\n{}", lines.join("\n"))
            }
        }
        ("approvals", "show") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            let id = call.arg("id");
            match gate_for_channel(worker, &id) {
                Ok(gate) => crate::cli::approvals::render_show(&gate.id)
                    .unwrap_or_else(|error| format!("Could not show `{id}`: {error}")),
                Err(e) => format!("Could not show `{id}`: {e}"),
            }
        }
        ("approvals", "approve") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            let id = call.arg("id");
            let gate = match gate_for_channel(worker, &id) {
                Ok(gate) => gate,
                Err(error) => return format!("Could not approve `{id}`: {error}"),
            };
            // The identity is the deployment's — one file, answering on every
            // surface — so approving a rewrite of it reaches far outside the
            // room the approver is trusted in. `/identity show` already needs
            // admin; approving a change to it cannot need less.
            if rank < 2 && gate.executor == "identity" {
                return denied("server admins (an identity change is deployment-wide)");
            }
            match crate::action::execute_gate(&gate.id, caller, None).await {
                Ok(g) => format!("Approved `{}` ({}).", g.id, g.intent),
                Err(e) => format!("Could not approve `{id}`: {e}"),
            }
        }
        ("approvals", "deny") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            let id = call.arg("id");
            let gate = match gate_for_channel(worker, &id) {
                Ok(gate) => gate,
                Err(error) => return format!("Could not deny `{id}`: {error}"),
            };
            match crate::action::deny_gate(&gate.id, caller, None) {
                Ok(g) => format!("Denied `{}` ({}).", g.id, g.intent),
                Err(e) => format!("Could not deny `{id}`: {e}"),
            }
        }
        ("task", "ls") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            let mut tasks: Vec<_> = crate::work::tms::list_all()
                .into_iter()
                .filter(|task| task.worker == worker)
                .collect();
            tasks.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            let recurring: Vec<_> = crate::work::tms::list_recurring()
                .into_iter()
                .filter(|recurring| recurring.worker == worker)
                .collect();
            if tasks.is_empty() && recurring.is_empty() {
                "No tasks.".into()
            } else {
                let mut lines: Vec<String> = tasks
                    .iter()
                    .map(|t| {
                        let when = t
                            .scheduled_at
                            .as_deref()
                            .map(|at| format!(" (at {at})"))
                            .unwrap_or_default();
                        let deps = if t.depends_on.is_empty() { "" } else { " ⛓" };
                        format!(
                            "• `{}` [{}{deps}] {}{when}",
                            t.id,
                            t.state,
                            first_words(&t.prompt)
                        )
                    })
                    .collect();
                for r in &recurring {
                    lines.push(format!(
                        "↻ `{}` [{}] {}{}",
                        r.id,
                        r.schedule,
                        if r.system { "[system] " } else { "" },
                        first_words(&r.prompt)
                    ));
                }
                format!("Tasks:\n{}", lines.join("\n"))
            }
        }
        ("task", "add") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            let prompt = call.arg("prompt");
            match crate::work::tms::add(
                worker,
                crate::work::tms::Draft {
                    prompt,
                    created_by: "user".into(),
                    standing: "owner".into(),
                    tags: crate::work::tms::Tags {
                        provider: Some(memory_context.provider.clone()).filter(|p| !p.is_empty()),
                        // The surface, not the logical channel: this id is
                        // handed to a send tool and to the host's failure
                        // notice, and only a surface is one a platform
                        // accepts (same precedence as `file_task`, cc156a8).
                        channel: memory_context
                            .surface_id
                            .clone()
                            .or_else(|| memory_context.channel_id.clone()),
                        user: memory_context.user_id.clone(),
                    },
                    ..Default::default()
                },
            ) {
                Ok(t) => format!(
                    "Queued `{}` for {} — it runs when the dispatcher picks it up.",
                    t.id, t.worker
                ),
                Err(e) => format!("Could not queue the task: {e}"),
            }
        }
        ("task", "show") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            let id = call.arg("id");
            match task_for_channel(worker, &id) {
                Err(error) => format!("Could not show `{id}`: {error}"),
                Ok(t) => {
                    let mut lines = vec![
                        format!("Task `{}` — {} [{}]", t.id, t.worker, t.state),
                        format!(
                            "filed by {} ({}) · ceiling {} min · updated {}",
                            t.created_by, t.standing, t.ceiling_min, t.updated_at
                        ),
                    ];
                    if let Some(at) = &t.scheduled_at {
                        lines.push(format!("scheduled {at}"));
                    }
                    if !t.depends_on.is_empty() {
                        lines.push(format!("depends on {}", t.depends_on.join(", ")));
                    }
                    if let Some(run) = &t.run_id {
                        lines.push(format!("run {run}"));
                    }
                    let gates = crate::action::gate::pending_for_task(&t.id);
                    if !gates.is_empty() {
                        lines.push(format!(
                            "pending approval: {}",
                            gates
                                .iter()
                                .map(|g| g.id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                    lines.push(format!(
                        "prompt: {}",
                        crate::run::runlog::one_line(&t.prompt, 200)
                    ));
                    lines.join("\n")
                }
            }
        }
        ("task", "requeue") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            let id = call.arg("id");
            let task = match task_for_channel(worker, &id) {
                Ok(task) => task,
                Err(error) => return format!("Could not requeue `{id}`: {error}"),
            };
            match crate::work::tms::requeue(&task.id) {
                Ok(msg) => msg,
                Err(e) => format!("Could not requeue `{id}`: {e}"),
            }
        }
        ("runs", "ls") => {
            if rank < 2 {
                return denied("server admins");
            }
            let runs: Vec<String> = crate::run::runlog::list()
                .into_iter()
                .filter(|r| r.worker == worker)
                .take(10)
                .map(|r| {
                    format!(
                        "• `{}` [{}] {} started {}",
                        r.id, r.state, r.kind, r.started_at
                    )
                })
                .collect();
            if runs.is_empty() {
                format!("No runs for {worker} yet.")
            } else {
                format!("{worker}'s recent sessions:\n{}", runs.join("\n"))
            }
        }
        ("runs", "show") => {
            if rank < 2 {
                return denied("server admins");
            }
            let id = call.arg("run");
            match run_for_channel(worker, &id) {
                Err(e) => format!("Could not show `{id}`: {e}"),
                Ok(run) => {
                    let mut lines = vec![
                        format!("Run `{}` — {} [{}]", run.id, run.worker, run.state),
                        format!("kind {} · started {}", run.kind, run.started_at),
                    ];
                    if let Some(ended) = &run.ended_at {
                        lines.push(format!("ended {ended}"));
                    }
                    if let Some(task) = &run.task_id {
                        lines.push(format!("task {task}"));
                    }
                    if let Some(channel) = &run.channel_id {
                        lines.push(format!("channel {channel}"));
                    }
                    lines.push(format!("full detail: roster server runs show {}", run.id));
                    lines.join("\n")
                }
            }
        }
        ("channel", "show") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            let s = super::discord::channel_settings_all()
                .get(channel_id)
                .cloned()
                .unwrap_or_default();
            let purpose = std::fs::read_to_string(purpose_path(channel_id))
                .ok()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty());
            let described = crate::cli::channel::describe(channel_id);
            let place = if described == "-" {
                String::new()
            } else {
                format!(" — {described}")
            };
            format!(
                "This channel ({channel_id}{place}):\n\
                 trust: **{}** · mode: **{}**\n\
                 purpose: {}",
                if s.trusted { "trusted" } else { "untrusted" },
                s.mode,
                purpose.as_deref().unwrap_or("(none — /purpose set)")
            )
        }
        ("channel", "trust") => {
            if rank < 2 {
                return denied("server admins");
            }
            if let Err(e) = set_channel_trust(channel_id, true) {
                return format!("Couldn't update this channel: {e}");
            }
            "This channel's participants are now **trusted** — they can administer, and I'll reply here without a gate.".into()
        }
        ("channel", "untrust") => {
            if rank < 2 {
                return denied("server admins");
            }
            if let Err(e) = set_channel_trust(channel_id, false) {
                return format!("Couldn't update this channel: {e}");
            }
            "This channel's participants are now **untrusted** — they can talk to me, but not administer, and my replies here will be gated.".into()
        }
        ("channel", "mode") => {
            if rank < 2 {
                return denied("server admins");
            }
            let mode = call.arg("mode");
            if mode != "all" && mode != "mention" {
                return "Mode must be `all` or `mention`.".into();
            }
            if let Err(e) = set_channel_mode(channel_id, &mode) {
                return format!("Couldn't update this channel: {e}");
            }
            if mode == "all" {
                "I'll now read **every** message here and decide whether to respond.".into()
            } else {
                "I'll now respond here **only when @mentioned**.".into()
            }
        }
        ("purpose", "show") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            match std::fs::read_to_string(purpose_path(channel_id)) {
                Ok(p) if !p.trim().is_empty() => {
                    format!("This channel's purpose:\n```\n{}\n```", p.trim())
                }
                _ => "This channel has no purpose set yet. Set one with `/purpose set`.".into(),
            }
        }
        ("purpose", "set") => {
            if rank < 1 {
                return denied("trusted participants");
            }
            let text = call.arg("text");
            let path = purpose_path(channel_id);
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            match std::fs::write(&path, format!("{}\n", text.trim())) {
                Ok(()) => "This channel's purpose is updated. It'll shape how I act here from your next message.".into(),
                Err(e) => format!("Could not set purpose: {e}"),
            }
        }
        ("status", "") => {
            if rank < 2 {
                return denied("server admins");
            }
            let mut by_state: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            for t in crate::work::tms::list_all()
                .into_iter()
                .filter(|t| t.worker == worker)
            {
                *by_state.entry(t.state).or_insert(0) += 1;
            }
            let queue_line = if by_state.is_empty() {
                "empty".to_string()
            } else {
                by_state
                    .iter()
                    .map(|(state, n)| format!("{n} {state}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let gates = crate::action::gate::for_worker(worker)
                .iter()
                .filter(|g| g.state == "pending")
                .count();
            format!(
                "{worker}\ntasks: {queue_line}\npending approval: {gates}\nfull detail: roster channel show {worker}"
            )
        }
        ("actions", "") => {
            if rank < 2 {
                return denied("server admins");
            }
            let subject = format!("org/{worker}");
            let policy = crate::action::load_action_policy();
            let lines: Vec<String> = policy
                .actions
                .iter()
                .filter(|g| crate::gateway::scope::applies(&g.scope, &subject))
                .map(|grant| {
                    let (executed, denied_n) = crate::action::gate::history(worker, &grant.name);
                    format!(
                        "• {} (default {}) — {} executed, {} denied",
                        grant.name, grant.trust, executed, denied_n
                    )
                })
                .collect();
            if lines.is_empty() {
                format!("{worker} has no action grants — it can propose nothing.")
            } else {
                format!(
                    "{worker}'s action trust:\n{}\nrules and promotion: roster channel actions {worker}",
                    lines.join("\n")
                )
            }
        }
        ("identity", "show") => {
            if rank < 2 {
                return denied("server admins");
            }
            match std::fs::read_to_string(crate::run::boxed::identity_path()) {
                Ok(p) if !p.trim().is_empty() => {
                    format!("This deployment's identity:\n```\n{}\n```", p.trim())
                }
                _ => "This deployment has no identity.md set.".into(),
            }
        }
        _ => "Unknown command — /help lists them.".into(),
    }
}

fn first_words(s: &str) -> String {
    let s = s.replace('\n', " ");
    // Char-safe truncation: a byte slice at 60 panics on multibyte input and
    // takes down the listener task.
    if s.chars().count() > 60 {
        format!("{}…", s.chars().take(60).collect::<String>())
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_command_names_still_parse() {
        assert_eq!(canonical("gates"), "approvals");
        assert!(parse("/gates ls").is_ok());
        assert!(parse("/queue ls").is_ok());
    }

    #[test]
    fn completes_commands_subcommands_and_values() {
        // slot 0: the command, '/' included in the replaced range
        let (from, c) = complete("/ap", 3, "w");
        assert_eq!((from, c), (0, vec!["/approvals".to_string()]));
        // slot 1: subcommands of the typed command
        let (_, c) = complete("/purpose s", 10, "w");
        assert_eq!(c, vec!["set".to_string(), "show".to_string()]);
        // slot 2: argument values, prefix-filtered (a space starts the slot)
        let (from, c) = complete("/channel mode a", 15, "w");
        assert_eq!((from, c), (14, vec!["all".to_string()]));
        // not a slash line → nothing
        assert!(complete("hello /wor", 10, "w").1.is_empty());
        // beyond the last argument → nothing
        assert!(complete("/gates ls extra ", 16, "w").1.is_empty());
    }

    /// An identity gate rewrites `config/identity.md`, which answers on every
    /// surface this deployment speaks through. Trust is earned per room, so a
    /// participant trusted in one room must not be able to rewrite who the
    /// deployment is everywhere else — `/identity show` already needs admin.
    #[test]
    fn a_trusted_participant_cannot_approve_an_identity_change() {
        // Sync test + block_on: the env guard must outlive every call, and
        // holding a MutexGuard across an await is a lint (and a deadlock
        // waiting to happen).
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());

        let pending = |id: &str, intent: &str, executor: &str| crate::action::gate::Gate {
            id: id.into(),
            worker: "ops".into(),
            intent: intent.into(),
            executor: executor.into(),
            payload: serde_json::json!({}),
            rationale: String::new(),
            run_id: String::new(),
            task_id: String::new(),
            state: "pending".into(),
            filed_at: "2026-07-25T00:00:00Z".into(),
            decided_by: None,
            decided_at: None,
            decision_note: None,
            executed_at: None,
            result: None,
            error: None,
        };
        crate::action::gate::save(&pending("g-identity", "identity", "identity")).unwrap();
        crate::action::gate::save(&pending("g-email", "email-send", "email")).unwrap();

        let ctx = RunContext::clean();
        let call = parse("/approvals approve g-identity").unwrap();
        let out = rt.block_on(run("ops", &call, "ops", &ctx, "trusted", "discord:jane"));
        assert!(out.contains("Not permitted"), "{out}");
        assert!(out.contains("deployment-wide"), "{out}");

        // This narrows one executor, not the whole desk: a trusted
        // participant still reaches every other gate in their room.
        let call = parse("/approvals approve g-email").unwrap();
        let out = rt.block_on(run("ops", &call, "ops", &ctx, "trusted", "discord:jane"));
        assert!(!out.contains("Not permitted"), "{out}");
    }

    #[test]
    fn commands_cannot_read_or_mutate_another_channels_state() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());

        let add_task = |worker: &str, prompt: &str| {
            crate::work::tms::add(
                worker,
                crate::work::tms::Draft {
                    prompt: prompt.into(),
                    created_by: "user".into(),
                    standing: "owner".into(),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let slack_task = add_task("slack-room", "slack task");
        let discord_task = add_task("discord-room", "discord secret task");

        let add_recurring = |worker: &str, id: &str, prompt: &str| {
            let current = crate::work::tms::load(worker);
            crate::work::tms::set_tasks(
                worker,
                current.version,
                current.tasks,
                vec![crate::work::tms::Recurring {
                    id: id.into(),
                    worker: worker.into(),
                    prompt: prompt.into(),
                    schedule: "every 30m".into(),
                    window: None,
                    spawn_policy: "skip-if-previous-open".into(),
                    standing: "proactive".into(),
                    ceiling_min: 30.0,
                    tags: Default::default(),
                    context: Default::default(),
                    system: false,
                }],
                &RunContext::clean(),
            )
            .unwrap();
        };
        add_recurring("slack-room", "r-slack", "slack recurring");
        add_recurring("discord-room", "r-discord", "discord secret recurring");

        let pending_gate = |id: &str, worker: &str, intent: &str| crate::action::gate::Gate {
            id: id.into(),
            worker: worker.into(),
            intent: intent.into(),
            executor: "identity".into(),
            payload: serde_json::json!({"body": format!("{worker} secret")}),
            rationale: String::new(),
            run_id: String::new(),
            task_id: String::new(),
            state: "pending".into(),
            filed_at: "2026-07-27T00:00:00Z".into(),
            decided_by: None,
            decided_at: None,
            decision_note: None,
            executed_at: None,
            result: None,
            error: None,
        };
        crate::action::gate::save(&pending_gate("g-slack", "slack-room", "slack action")).unwrap();
        crate::action::gate::save(&pending_gate(
            "g-discord",
            "discord-room",
            "discord secret action",
        ))
        .unwrap();

        let slack_run = crate::run::boxed::new_run_id();
        crate::run::runlog::start(&slack_run, "slack-room", "session", None).unwrap();
        crate::run::runlog::finish(&slack_run, "exit", Some(0)).unwrap();
        let discord_run = crate::run::boxed::new_run_id();
        crate::run::runlog::start(&discord_run, "discord-room", "session", None).unwrap();
        crate::run::runlog::finish(&discord_run, "exit", Some(0)).unwrap();

        let ctx = RunContext::clean();
        let execute = |line: &str| {
            let call = parse(line).unwrap();
            rt.block_on(run(
                "slack-room",
                &call,
                "D-slack",
                &ctx,
                "admin",
                "slack:U-admin",
            ))
        };

        let tasks = execute("/task ls");
        assert!(tasks.contains(&slack_task.id), "{tasks}");
        assert!(tasks.contains("r-slack"), "{tasks}");
        assert!(!tasks.contains(&discord_task.id), "{tasks}");
        assert!(!tasks.contains("discord secret"), "{tasks}");

        let show = execute(&format!("/task show {}", discord_task.id));
        assert!(show.starts_with("Could not show"), "{show}");
        assert!(!show.contains("discord secret"), "{show}");
        let requeue = execute(&format!("/task requeue {}", discord_task.id));
        assert!(requeue.starts_with("Could not requeue"), "{requeue}");

        let approvals = execute("/approvals ls");
        assert!(approvals.contains("g-slack"), "{approvals}");
        assert!(!approvals.contains("g-discord"), "{approvals}");
        assert!(!approvals.contains("discord secret"), "{approvals}");
        let show = execute("/approvals show g-discord");
        assert!(show.starts_with("Could not show"), "{show}");
        let approve = execute("/approvals approve g-discord");
        assert!(approve.starts_with("Could not approve"), "{approve}");
        let deny = execute("/approvals deny g-discord");
        assert!(deny.starts_with("Could not deny"), "{deny}");
        assert_eq!(
            crate::action::gate::load("g-discord").unwrap().state,
            "pending"
        );

        let runs = execute("/runs ls");
        assert!(runs.contains(&slack_run), "{runs}");
        assert!(!runs.contains(&discord_run), "{runs}");
        let show = execute(&format!("/runs show {discord_run}"));
        assert!(show.starts_with("Could not show"), "{show}");

        let task_completions = complete("/task show ", 11, "slack-room").1;
        assert!(task_completions.contains(&slack_task.id));
        assert!(!task_completions.contains(&discord_task.id));
        let gate_completions = complete("/approvals show ", 16, "slack-room").1;
        assert!(gate_completions.contains(&"g-slack".to_string()));
        assert!(!gate_completions.contains(&"g-discord".to_string()));
        let run_completions = complete("/runs show ", 11, "slack-room").1;
        assert!(run_completions.contains(&slack_run));
        assert!(!run_completions.contains(&discord_run));
    }

    #[test]
    fn first_words_is_char_safe_on_multibyte() {
        // A multibyte char straddling byte 60 must not panic.
        let s = "é".repeat(80); // 160 bytes, 80 chars; byte 60 splits a char
        let out = first_words(&s);
        assert!(out.ends_with('…'));
        assert_eq!(out.chars().count(), 61); // 60 chars + ellipsis
                                             // Short strings pass through untouched.
        assert_eq!(first_words("hello"), "hello");
    }
}
