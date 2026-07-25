//! The on-disk layout, in one place. Every path the control plane reads or
//! writes is minted here, so the layout is defined in exactly one file.
//!
//! Roster follows the XDG Base Directory standard — the deployment lives
//! outside the code, in three roots:
//!
//!   config  $XDG_CONFIG_HOME/roster   (~/.config/roster)     hand-edited only
//!     identity.md  org.toml  providers.toml
//!     connections/<name>.toml  channels/<slug>/channel.toml
//!   data    $XDG_DATA_HOME/roster     (~/.local/share/roster)  durable — THE BACKUP SET
//!     vault/  ca/  channel-index/  audit/*.jsonl  trash/
//!     channels/<slug>/{store,store-snapshots,tasks,journal,gates,
//!                      knowledge,skills,messages.jsonl,files,purpose.md}
//!   state   $XDG_STATE_HOME/roster    (~/.local/state/roster)  reconstructible/prunable
//!     runs/<slug>/<run-id>/  identity/  locks/  outbox/
//!
//! One deployment is one identity; one channel is one mind. Everything the
//! model writes hangs off `data/channels/<slug>/` — that subtree IS the
//! channel, which is what makes rooms separate filesystems rather than a
//! convention (docs/plans/one-identity-one-room.md). What the operator
//! authors stays deployment-wide in `config/`.
//!
//! Self-contained mode: if `ROSTER_ROOT` is set, the three roots are
//! `$ROSTER_ROOT/{config,data,state}` — for tests, scratch deployments, and
//! side-by-side instances. There is no config or state in the code checkout,
//! and the box mounts none of these directories — nothing to shadow.

use std::path::PathBuf;

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}

fn base(xdg_env: &str, xdg_default: &str, root_sub: &str) -> PathBuf {
    if let Ok(root) = std::env::var("ROSTER_ROOT") {
        return PathBuf::from(root).join(root_sub);
    }
    std::env::var(xdg_env)
        .map(PathBuf::from)
        .unwrap_or_else(|_| home().join(xdg_default))
        .join("roster")
}

pub fn config_root() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config", "config")
}

pub fn data_root() -> PathBuf {
    base("XDG_DATA_HOME", ".local/share", "data")
}

pub fn state_root() -> PathBuf {
    base("XDG_STATE_HOME", ".local/state", "state")
}

/// A channel handle may arrive as a bare slug ("dobby") or a subject
/// ("org/dobby"); directories are keyed by the bare slug.
pub fn short_worker(worker: &str) -> &str {
    worker.rsplit('/').next().unwrap_or(worker)
}

// ── config (hand-edited; nothing here is machine-written) ────────────────────

pub fn org_file() -> PathBuf {
    config_root().join("org.toml")
}

/// Admin overlay on the provider registry shipped in the binary.
pub fn providers_file() -> PathBuf {
    config_root().join("providers.toml")
}

/// Service connections — one file per connected service (docs/connections.md),
/// machine-scaffolded by `roster connection add`, human-owned thereafter.
pub fn connections_dir() -> PathBuf {
    config_root().join("connections")
}

/// The deployment's identity — who this Roster *is*, on every surface it
/// speaks through. There is exactly one
/// (docs/plans/one-identity-one-room.md): a second persona is a second
/// deployment under its own `ROSTER_ROOT`, not a second file here.
pub fn identity_file() -> PathBuf {
    config_root().join("identity.md")
}

/// Per-channel config — optional, and only ever *narrowing*. A channel with
/// no directory here runs on the deployment's policy, which is the normal
/// case; nothing machine-writes into it.
pub fn channels_config_dir() -> PathBuf {
    config_root().join("channels")
}

pub fn channel_config_dir(slug: &str) -> PathBuf {
    channels_config_dir().join(slug)
}

/// A channel's spec: grants and budgets it narrows, and its settings.
pub fn channel_spec_file(slug: &str) -> PathBuf {
    channel_config_dir(slug).join("channel.toml")
}

/// Where worker specs used to live. Nothing is read from here — these two
/// survive so the loader can *detect* an unmigrated deployment and refuse it
/// by name, rather than booting with none of its grants.
pub fn workers_dir() -> PathBuf {
    config_root().join("workers")
}

pub fn worker_dir(name: &str) -> PathBuf {
    workers_dir().join(short_worker(name))
}

// ── data: secrets ─────────────────────────────────────────────────────────────

pub fn vault_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("ROSTER_VAULT_DIR") {
        return PathBuf::from(dir);
    }
    data_root().join("vault")
}

pub fn ca_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("ROSTER_CA_DIR") {
        return PathBuf::from(dir);
    }
    data_root().join("ca")
}

// ── data: per-channel footprint (one subtree = one mind; D11 export) ─────────

/// The TMS partition document (docs/work.md).
pub fn channel_tasks_file(channel: &str) -> PathBuf {
    channel_dir(channel).join("tasks").join("tasks.json")
}

/// The TMS journal: completed/failed tasks and expired templates, append-only.
pub fn channel_tasks_journal(channel: &str) -> PathBuf {
    channel_dir(channel).join("tasks").join("journal.jsonl")
}

/// The box-facing view of a channel's partition (state: rewritten in place on
/// every mutation so live bind mounts stay fresh; edits to it are scratch).
pub fn tms_view_file(channel: &str) -> PathBuf {
    state_root()
        .join("tms-view")
        .join(format!("{}.json", short_worker(channel)))
}

/// Where the running daemon records its gateway binding (port, addresses,
/// config root, pid) — how the CLI, boxes, and probes find the gateway
/// without assuming the well-known port.
pub fn gateway_state_file() -> PathBuf {
    state_root().join("gateway.json")
}

/// Recurrence cursors (last spawn per template) — reconstructible state.
pub fn tms_cursors_file() -> PathBuf {
    state_root().join("tms-cursors.json")
}

pub fn channel_journal_file(channel: &str) -> PathBuf {
    channel_dir(channel).join("journal").join("events.jsonl")
}

/// The channel's durable store — everything the model keeps between runs in
/// this room, mounted rw at `$HOME/store`. Its `memory/` subdirectory is the
/// room's account of its people.
pub fn channel_store_dir(channel: &str) -> PathBuf {
    channel_dir(channel).join("store")
}

/// Rotating rsync snapshots of the store (backups protect against bad runs,
/// not disk loss — see docs/plans/worker-environment.md).
pub fn channel_store_snapshots_dir(channel: &str) -> PathBuf {
    channel_dir(channel).join("store-snapshots")
}

pub fn channel_knowledge_dir(channel: &str) -> PathBuf {
    channel_dir(channel).join("knowledge")
}

/// The channel's host-canonical skills (mind/skills.rs): a bare repo the box
/// never touches directly — runs mount a materialized checkout.
pub fn channel_skills_dir(channel: &str) -> PathBuf {
    channel_dir(channel).join("skills")
}

pub fn channel_gates_pending_dir(channel: &str) -> PathBuf {
    channel_dir(channel).join("gates").join("pending")
}

pub fn channel_gates_resolved_dir(channel: &str) -> PathBuf {
    channel_dir(channel).join("gates").join("resolved")
}

/// Registries that are genuinely global, kept OUT of `data/channels/` so a
/// `read_dir` there returns exactly the channel set and nothing else. Every
/// enumerator — dispatch, gates, the CLI — walks that directory; leaving
/// loose JSON beside the channels means each one carries a filter, and one
/// of them eventually forgets.
pub fn channel_index_dir() -> PathBuf {
    data_root().join("channel-index")
}

/// slug → member surface ids.
pub fn channel_links_file() -> PathBuf {
    channel_index_dir().join("links.json")
}

/// Per-channel trust and response mode, keyed by slug.
pub fn channel_settings_file() -> PathBuf {
    channel_index_dir().join("settings.json")
}

// ── data: channels and the permanent record ──────────────────────────────────

pub fn channels_dir() -> PathBuf {
    data_root().join("channels")
}

/// One channel's whole footprint: everything the model writes in that room.
/// Accepts a bare slug or a subject (`org/<slug>`) — the two name the same
/// room, and half the callers hold one form, half the other.
pub fn channel_dir(channel: &str) -> PathBuf {
    channels_dir().join(short_worker(channel))
}

/// Human identity of a channel (platform, server, name) — written by the
/// listeners as they learn it, read wherever a bare id would be illegible.
pub fn channel_meta_file(channel_id: &str) -> PathBuf {
    channel_dir(channel_id).join("meta.json")
}

fn audit_dir() -> PathBuf {
    data_root().join("audit")
}

pub fn decisions_log() -> PathBuf {
    audit_dir().join("decisions.jsonl")
}

// Test builds redirect the ledger to a temp file (see gateway::ledger), so the
// real audit path goes unused there.
#[cfg_attr(test, allow(dead_code))]
pub fn usage_log() -> PathBuf {
    audit_dir().join("usage.jsonl")
}

pub fn credentials_log() -> PathBuf {
    audit_dir().join("credentials.jsonl")
}

pub fn messages_log() -> PathBuf {
    audit_dir().join("messages.jsonl")
}

// ── state: reconstructible or prunable ───────────────────────────────────────

pub fn runs_dir() -> PathBuf {
    state_root().join("runs")
}

/// One worker's complete run history — the box mounts this read-only at
/// `$HOME/self/runs` (a worker is scoped to channels that can be trusted,
/// so its own raw record — transcripts included — is its to read).
pub fn channel_runs_dir(worker: &str) -> PathBuf {
    runs_dir().join(short_worker(worker))
}

/// Where a NEW run's dir is created. `runlog::start` is the only creator;
/// everything else resolves through `run_dir`.
pub fn new_run_dir(worker: &str, run_id: &str) -> PathBuf {
    channel_runs_dir(worker).join(run_id)
}

/// Resolve an existing run's dir: the per-worker layout
/// (`runs/<worker>/<run-id>`), falling back to the pre-2026-07 global
/// layout (`runs/<run-id>`) for history predating the per-worker layout.
pub fn run_dir(run_id: &str) -> PathBuf {
    let root = runs_dir();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for e in entries.flatten() {
            let cand = e.path().join(run_id);
            if cand.is_dir() {
                return cand;
            }
        }
    }
    root.join(run_id)
}

/// Ephemeral per-run box identity tokens (proxy credentials → subject).
pub fn identity_dir() -> PathBuf {
    state_root().join("identity")
}

pub fn locks_dir() -> PathBuf {
    state_root().join("locks")
}

/// The lock file backing a logical resource (see `statefile::FileLock`). The
/// name identifies the resource — `"tms-<worker>"`, `"gates-<worker>"`,
/// `"channels"` — not the data file it guards.
pub fn lock_file(name: &str) -> PathBuf {
    locks_dir().join(format!("{name}.flock"))
}

/// The lock a platform listener holds so two servers never both connect the
/// same bot. Keyed on the credential: one deployment is one bot per platform.
pub fn listener_lock(credential: &str) -> PathBuf {
    locks_dir().join(format!("{credential}.lock"))
}

pub fn outbox_dir() -> PathBuf {
    state_root().join("outbox")
}

/// Readline history for `roster talk` — operator convenience, prunable.
pub fn talk_history_file() -> PathBuf {
    state_root().join("talk-history")
}

/// When the operator's terminal last displayed a channel's deliveries —
/// drives the `while you were away` replay cursor. Prunable.
pub fn talk_seen_file(channel_id: &str) -> PathBuf {
    state_root()
        .join("talk-seen")
        .join(format!("{channel_id}.txt"))
}

/// When each box image was last successfully pulled — lets CLI-started runs
/// skip a per-invocation `docker pull` that the daemon already keeps fresh.
pub fn image_pulls_file() -> PathBuf {
    state_root().join("image-pulls.json")
}

/// When the open-host-egress note was last shown to the operator. Prunable.
pub fn egress_note_marker() -> PathBuf {
    state_root().join("egress-note-shown")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Channel paths accept a bare slug or a subject: they name the same
    /// room, and half the callers hold one form, half the other.
    #[test]
    fn channel_handles_normalize() {
        assert_eq!(channel_dir("dobby"), channel_dir("org/dobby"));
        assert_eq!(channel_store_dir("org/dobby").file_name().unwrap(), "store");
        assert_eq!(channel_store_dir("dobby"), channel_store_dir("org/dobby"));
    }
}
