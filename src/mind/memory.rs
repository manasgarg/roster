//! Run provenance. Every run records WHO was in the room (provider, channel,
//! user, role) — the host's faithful account of what entered the run. The
//! record is core; contracts over it belong to their consumers: the host-repo
//! path (worker/knowledge.rs) derives clean-room eligibility from it, and the
//! participant scan (worker/boundary.rs) keys off these identifiers.
//! Interaction memory itself lives in the worker's store (`store/memory/`,
//! docs/store.md), owned and organized by the worker; the host's only
//! machinery is recall — a bounded, advisory window into that file compiled
//! into each run's input ([memory] in org.toml).

use crate::paths;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;

/// Recall bounds for the memory block ([memory] in org.toml, worker
/// overlays allowed). Recall is a convenience window, not an access
/// control: every run mounts the whole store anyway. Unknown keys in the
/// table are ignored.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryPolicy {
    pub enabled: bool,
    pub recall_max_notes: usize,
    pub recall_char_budget: usize,
}

impl Default for MemoryPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            recall_max_notes: 20,
            recall_char_budget: 6_000,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompiledMemoryPolicy {
    #[serde(default)]
    pub default: MemoryPolicy,
    #[serde(default)]
    pub workers: HashMap<String, MemoryPolicy>,
}

pub fn load_policy(worker: &str) -> MemoryPolicy {
    let compiled = crate::config::snapshot()
        .map(|c| c.memory.clone())
        .unwrap_or_default();
    compiled
        .workers
        .get(worker.strip_prefix("org/").unwrap_or(worker))
        .cloned()
        .unwrap_or(compiled.default)
}

/// Where a conversation's memory lives: inside that (worker × channel)
/// store, so a room's record travels with the room and not with the worker
/// (docs/plans/channel-scoped-memory.md).
pub fn memory_file(worker: &str, channel_id: &str) -> PathBuf {
    paths::worker_channel_store_dir(paths::short_worker(worker), channel_id)
        .join("memory")
        .join("memory.jsonl")
}

/// The pre-channel-scoping location, kept readable so a worker's older notes
/// still recall in rooms that have no migrated file of their own yet.
pub fn legacy_memory_file(worker: &str) -> PathBuf {
    paths::worker_store_dir(paths::short_worker(worker))
        .join("memory")
        .join("memory.jsonl")
}

/// A conversation's active memory notes, rank order: pinned first, then
/// newest. Reads the channel's own memory.jsonl fresh on every call — a note
/// written mid-session is eligible next turn. The file is the worker's to
/// write in that room's interactive runs; the host only reads.
///
/// A clean run recalls nothing. What keeps a room's memory of its people out
/// of a queued task is *exposure*, not the absence of a channel id — a task
/// belongs to the room that filed it, and once the channel is the mind it
/// always will. Reading `channel_id` here would hand room memory to exactly
/// the runs that hold writable gated clones.
pub fn recall_notes(worker: &str, context: &RunContext) -> Vec<Value> {
    if !context.carries_interaction() {
        return Vec::new();
    }
    let Some(channel_id) = context.channel_id.as_deref() else {
        return Vec::new();
    };
    let path = memory_file(worker, channel_id);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        // Not migrated yet: fall back to the worker-global file so a room
        // keeps recalling what it knew before the split.
        Err(_) => std::fs::read_to_string(legacy_memory_file(worker)).unwrap_or_default(),
    };
    active_notes(&text)
}

/// Parse + filter + rank a memory.jsonl. A later record with the same id
/// supersedes an earlier one (the worker's own update convention); retired
/// notes (`forgotten`/`disabled` flags, or a `forget` op) drop out.
fn active_notes(text: &str) -> Vec<Value> {
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut notes: Vec<Option<Value>> = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v.get("id").and_then(Value::as_str).map(String::from) {
            Some(id) => match by_id.get(&id) {
                Some(&slot) => notes[slot] = Some(v),
                None => {
                    by_id.insert(id, notes.len());
                    notes.push(Some(v));
                }
            },
            None => notes.push(Some(v)),
        }
    }
    let mut out: Vec<Value> = notes
        .into_iter()
        .flatten()
        .filter(|v| {
            v.get("op").and_then(Value::as_str) != Some("forget")
                && v.get("forgotten").and_then(Value::as_bool) != Some(true)
                && v.get("disabled").and_then(Value::as_bool) != Some(true)
                && v.get("note")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
        })
        .collect();
    out.sort_by(|a, b| {
        let pinned = |v: &Value| v.get("pinned").and_then(Value::as_bool) == Some(true);
        let ts = |v: &Value| {
            v.get("ts")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        pinned(b).cmp(&pinned(a)).then(ts(b).cmp(&ts(a)))
    });
    out
}

/// What entered a run — declared by the host where the run is born, never
/// inferred from which channel owns it (docs/plans/one-identity-one-room.md).
///
/// The distinction is load-bearing and about to become invisible. Today
/// "has a channel" and "carries what people said" happen to coincide, so the
/// predicate below could read `channel_id.is_some()`. Once one channel *is*
/// one mind, every run has a channel and that reading is a tautology: it
/// would mark every run exposed, make every gated repo permanently
/// read-only, and look exactly like the boundary working.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Exposure {
    /// No utterance, no participant identifier, no room history and no room
    /// memory reached this run. The channel is the run's *owner*, not its
    /// audience: a queued task belongs to a room without anyone being in it.
    Clean,
    /// Conversation content is present — live turns, a history block, room
    /// memory, or relayed third-party text.
    ///
    /// The default, and deliberately so: a field nobody set must never open
    /// the door. A forgotten producer costs a read-only clone; the reverse
    /// costs the clean-room guarantee.
    #[default]
    Conversation,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RunContext {
    pub provider: String,
    /// The logical channel this run serves (channel/links.rs) — the unit of
    /// history, purpose, trust, and the channel store. Equal to the surface
    /// id for every unlinked surface.
    pub channel_id: Option<String>,
    /// The platform-native surface the triggering message arrived on — the
    /// ground truth of where it physically happened, and the reply target.
    /// Absent on records from before the surface/channel split (there the
    /// channel id IS the surface).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
    pub user_id: Option<String>,
    pub message_id: Option<String>,
    /// Slack thread the inbound message belongs to (its own ts, or the parent's).
    /// Carried so a reply lands back in the thread, not the channel top level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_ts: Option<String>,
    pub role: String,
    pub is_dm: bool,
    /// The run's prompt embeds inbound third-party content (a relay task) —
    /// interaction content even without channel/user identifiers.
    pub inbound: bool,
    /// What this run was exposed to. Host-set at the run's birth; absent
    /// from every box-writable document, so nothing inside a box can declare
    /// its own privilege.
    pub exposure: Exposure,
}

impl RunContext {
    /// Did interaction content or context enter this run? A provenance fact,
    /// not a judgment — what it *means* belongs to the consumers: the
    /// host-repo path derives clean-room eligibility from it (docs/repos.md),
    /// the participant scan decides whether to engage. One predicate, shared
    /// by provisioning and the push gate.
    ///
    /// The declaration is the signal; the participant identifiers are a
    /// **floor** under it, forcing the exposed answer even if a producer
    /// declared Clean while carrying someone's data.
    ///
    /// Two fields are deliberately *not* in the floor. `channel_id` says who
    /// *owns* the run, which is not evidence of what entered it. `role` says
    /// with whose authority it ran — an operator's own `host-op` CLI
    /// invocation has a role and no conversation whatsoever.
    pub fn carries_interaction(&self) -> bool {
        self.exposure == Exposure::Conversation
            || self.user_id.is_some()
            || self.message_id.is_some()
    }

    /// A run that belongs to a channel but carries none of its conversation:
    /// a queued task, a recurrence, an operator's own invocation. The only
    /// shape that earns a writable gated clone.
    pub fn clean() -> Self {
        RunContext {
            exposure: Exposure::Clean,
            ..Default::default()
        }
    }

    /// The fail-closed context for when a run's real record can't be read:
    /// it claims interaction content, so the participant scan still runs and
    /// clean-room eligibility is denied, instead of an unreadable file
    /// silently disabling the boundary.
    pub fn assume_interaction() -> Self {
        RunContext {
            inbound: true,
            exposure: Exposure::Conversation,
            ..Default::default()
        }
    }
}

fn run_context_path(run_id: &str) -> PathBuf {
    paths::run_dir(run_id).join("run-context.json")
}

/// The context file's pre-store name. Read-only fallback so runs recorded
/// before the rename keep their provenance.
fn legacy_run_context_path(run_id: &str) -> PathBuf {
    paths::run_dir(run_id).join("memory-context.json")
}

pub fn save_run_context(run_id: &str, context: &RunContext) -> Result<(), String> {
    if run_id.is_empty() {
        return Ok(());
    }
    let path = run_context_path(run_id);
    let dir = path.parent().ok_or("bad run context path")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(
        &tmp,
        format!(
            "{}\n",
            serde_json::to_string_pretty(context).map_err(|e| e.to_string())?
        ),
    )
    .map_err(|e| e.to_string())?;
    std::fs::rename(tmp, path).map_err(|e| e.to_string())
}

pub fn load_run_context(run_id: &str) -> RunContext {
    if run_id.is_empty() {
        // No run identity to key a context on (host-op / CLI paths). This is a
        // legitimate absence, not a failure, and carries no interaction content
        // — stated outright, because the default is the exposed case.
        return RunContext::clean();
    }
    let path = if run_context_path(run_id).exists() {
        run_context_path(run_id)
    } else {
        legacy_run_context_path(run_id)
    };
    match crate::statefile::read_if_present(&path) {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_else(|e| {
            eprintln!("run context for {run_id} is corrupt ({e}); failing closed as if it carried interaction content");
            RunContext::assume_interaction()
        }),
        // A dispatched run always writes its context; a missing or unreadable
        // one means that write was lost. Fail closed so the participant scan
        // still runs, rather than silently disabling the boundary.
        Ok(None) => {
            eprintln!("no run context for {run_id}; failing closed as if it carried interaction content");
            RunContext::assume_interaction()
        }
        Err(e) => {
            eprintln!("could not read run context for {run_id} ({e}); failing closed as if it carried interaction content");
            RunContext::assume_interaction()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The predicate must key on what *entered* the run, never on which
    /// channel owns it. Once one channel is one mind every run has a
    /// channel, so a predicate reading `channel_id` would answer "exposed"
    /// for everything — permanently read-only gated repos, wearing the face
    /// of a working boundary.
    #[test]
    fn exposure_decides_not_channel_identity() {
        // The shape this whole change exists to protect: a queued task that
        // belongs to a room but holds none of its conversation. Channel set,
        // and still clean.
        let bridged = RunContext {
            channel_id: Some("discord-rototo-general".into()),
            surface_id: Some("1451".into()),
            exposure: Exposure::Clean,
            ..Default::default()
        };
        assert!(
            !bridged.carries_interaction(),
            "a channel is ownership, not exposure"
        );
        assert!(!RunContext::clean().carries_interaction());

        // Everything that actually carries someone's words does.
        let session = RunContext {
            channel_id: Some("C123".into()),
            user_id: Some("U0AB".into()),
            role: "trusted".into(),
            exposure: Exposure::Conversation,
            ..Default::default()
        };
        assert!(session.carries_interaction());
        assert!(RunContext::assume_interaction().carries_interaction());

        // Unset means exposed: a producer that forgets to declare costs a
        // read-only clone, never the guarantee.
        assert!(RunContext::default().carries_interaction());
        assert_eq!(Exposure::default(), Exposure::Conversation);

        // The floor overrides a wrong declaration — participant identifiers
        // force the exposed answer even when someone claimed Clean.
        for leaky in [
            RunContext {
                exposure: Exposure::Clean,
                user_id: Some("U0AB".into()),
                ..Default::default()
            },
            RunContext {
                exposure: Exposure::Clean,
                message_id: Some("m1".into()),
                ..Default::default()
            },
        ] {
            assert!(
                leaky.carries_interaction(),
                "participant identifiers must override a Clean claim"
            );
        }

        // But `role` is authority, not exposure: an operator's own CLI run
        // has one and carries no conversation at all.
        let host_op = RunContext {
            exposure: Exposure::Clean,
            role: "host-op".into(),
            ..Default::default()
        };
        assert!(!host_op.carries_interaction());
    }

    /// A record written before this field existed must read as exposed.
    #[test]
    fn a_record_without_exposure_fails_closed() {
        let legacy: RunContext =
            serde_json::from_str(r#"{"provider":"discord","channel_id":"C1"}"#).unwrap();
        assert_eq!(legacy.exposure, Exposure::Conversation);
        assert!(legacy.carries_interaction());

        // And the field survives a round trip rather than silently resetting.
        let clean = RunContext::clean();
        let back: RunContext =
            serde_json::from_str(&serde_json::to_string(&clean).unwrap()).unwrap();
        assert_eq!(back.exposure, Exposure::Clean);
        assert!(!back.carries_interaction());
    }

    #[test]
    fn run_context_roundtrips_and_fails_closed() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());

        let ctx = RunContext {
            provider: "discord".into(),
            channel_id: Some("c1".into()),
            user_id: Some("u1".into()),
            role: "trusted".into(),
            ..Default::default()
        };
        save_run_context("r1", &ctx).unwrap();
        let loaded = load_run_context("r1");
        assert!(loaded.carries_interaction());
        assert_eq!(loaded.channel_id.as_deref(), Some("c1"));

        // A missing context fails closed: it claims interaction content.
        assert!(load_run_context("r-missing").carries_interaction());
        // The CLI/host-op path (no run id) legitimately carries none.
        assert!(!load_run_context("").carries_interaction());
    }
}
