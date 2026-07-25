//! What a channel is and knows. A channel is a mind
//! (docs/plans/one-identity-one-room.md): trusted context compilation, its
//! memory of the people in the room, Git-backed world knowledge, its journal,
//! and the policy over them. The identity it speaks with is the
//! deployment's, one file for every room.

pub mod boundary;
pub mod context;
pub mod journal;
pub mod knowledge;
pub mod memory;
pub mod skills;
pub mod storage;
pub mod store;

use crate::util::BErr;

/// Every governed subject this deployment has: its channels. A channel is a
/// mind now (docs/plans/one-identity-one-room.md), so the roster of workers
/// *is* the roster of rooms — those the registry names, plus any the
/// operator wrote a spec for.
pub fn names() -> Vec<String> {
    let mut names: Vec<String> = crate::channel::links::registered();
    names.extend(
        std::fs::read_dir(crate::paths::channels_config_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned()),
    );
    names.sort();
    names.dedup();
    names
}

/// Resolve a worker name against `workers/` — the guard that keeps a typo from
/// filing tasks for a worker that does not exist.
pub fn require_worker(name: &str) -> Result<(), BErr> {
    let have = names();
    if have.iter().any(|n| n == name) {
        return Ok(());
    }
    Err(format!(
        "no such channel \"{name}\"{}",
        if have.is_empty() {
            String::new()
        } else {
            format!(" (have: {})", have.join(", "))
        }
    )
    .into())
}
