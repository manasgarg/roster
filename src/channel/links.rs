//! Logical channels — the link registry (docs/plans/channel-semantics.md).
//! A channel is a group of surfaces experienced as one conversation; every
//! surface is implicitly its own singleton channel until an operator links
//! it, so this file holds only the exceptions. v1 links 1:1-shaped surfaces
//! only (DM-class and terminal), which makes uniform trust a theorem rather
//! than a rule to enforce. Linking merges conversation, never authority.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Registry {
    /// logical channel name -> its member surface ids, in link order.
    channels: BTreeMap<String, Vec<String>>,
}

pub(crate) fn safe_component(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':'))
}

fn registry_path() -> PathBuf {
    crate::paths::channel_links_file()
}

fn load() -> Registry {
    match crate::statefile::read_if_present(&registry_path()) {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_default(),
        _ => Registry::default(),
    }
}

fn save(reg: &Registry) -> Result<(), String> {
    let path = registry_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let body = format!(
        "{}\n",
        serde_json::to_string_pretty(reg).map_err(|e| e.to_string())?
    );
    crate::statefile::write_atomic(&path, body.as_bytes()).map_err(|e| e.to_string())
}

/// The logical channel a surface belongs to. Identity for every surface no
/// link names — the singleton default that makes the current deployment the
/// degenerate case of the model.
pub fn logical_of(surface_id: &str) -> String {
    let reg = load();
    for (name, members) in &reg.channels {
        if members.iter().any(|m| m == surface_id) {
            return name.clone();
        }
    }
    surface_id.to_string()
}

/// A channel's member surfaces: the linked set, or the surface itself
/// (singleton). Order is link order — the first member is the channel's
/// original surface.
pub fn surfaces_of(logical: &str) -> Vec<String> {
    let reg = load();
    reg.channels
        .get(logical)
        .cloned()
        .unwrap_or_else(|| vec![logical.to_string()])
}

/// The platform a surface lives on. `term` for a terminal channel; otherwise
/// the listener's own recorded classification, which is the only thing that
/// knows — a Slack id and a Discord id are both opaque strings. None for an
/// id nothing has ever classified: a logical name standing in for a surface
/// that does not exist is not a send target.
pub fn provider_of(surface_id: &str) -> Option<String> {
    if surface_id.starts_with("term-") {
        return Some("term".into());
    }
    let meta = crate::channel::discord::channel_meta(surface_id)?;
    match meta.get("platform").and_then(|v| v.as_str()) {
        Some(platform) => Some(platform.to_string()),
        // Meta from before surfaces carried a platform: only Discord wrote
        // meta then, and Slack has always stamped its own. Same reading as
        // `one_to_one` gives an unclassified record.
        None => Some("discord".into()),
    }
}

/// Where a channel can be reached, in link order: its own member surfaces
/// paired with the platform each lives on. Empty for a channel that owns no
/// surface — a worker-only run, with no room to answer in.
///
/// This is the whole answer to "where does this room's own work go", and the
/// reason it is a list rather than a platform default: a room is reachable on
/// its surfaces and on nothing else.
pub fn routes_of(logical: &str) -> Vec<(String, String)> {
    surfaces_of(logical)
        .into_iter()
        .filter_map(|surface| provider_of(&surface).map(|platform| (platform, surface)))
        .collect()
}

/// The channel's first reachable surface — the one it was opened on.
pub fn primary_route(logical: &str) -> Option<(String, String)> {
    routes_of(logical).into_iter().next()
}

/// Is this surface 1:1-shaped — a DM-class surface or a terminal channel?
/// v1 links only these: group rooms have audiences, and merging audiences
/// leaks by construction.
fn one_to_one(surface_id: &str) -> bool {
    if surface_id.starts_with("term-") {
        return true;
    }
    let Some(meta) = crate::channel::discord::channel_meta(surface_id) else {
        return false;
    };
    match meta.get("class").and_then(|v| v.as_str()) {
        Some(class) => class == "dm",
        // Meta from before surfaces were classified: only the DM path ever
        // wrote meta without a server; guild channels always carry one. The
        // listener rewrites the meta with a class on the next message, so
        // this reading serves only records it hasn't touched since.
        None => meta.get("server").is_none(),
    }
}

/// The linked channel this id appears in — as the channel's own name or as
/// a member surface. None for ids the registry doesn't mention (singletons).
pub fn in_registry(id: &str) -> Option<String> {
    let reg = load();
    if reg.channels.contains_key(id) {
        return Some(id.to_string());
    }
    reg.channels
        .iter()
        .find(|(_, members)| members.iter().any(|m| m == id))
        .map(|(name, _)| name.clone())
}

/// Link surfaces into one logical channel, creating it or extending it.
/// The operator's act (CLI, authenticated): the link merges conversation,
/// never authority. Fails closed on group-shaped surfaces, on a name that
/// collides with an existing surface's own id, and on surfaces already
/// linked elsewhere.
pub fn link(name: &str, surface_ids: &[String]) -> Result<(), String> {
    if !safe_component(name) {
        return Err("channel name must be a safe path component".into());
    }
    if surface_ids.is_empty() {
        return Err("link needs at least one surface id".into());
    }
    let mut reg = load();
    // The name must not shadow a real surface's singleton channel (unless
    // it names the group one of its own members belongs to).
    if !reg.channels.contains_key(name)
        && crate::paths::channel_meta_file(name).exists()
        && !surface_ids.iter().any(|s| s == name)
    {
        return Err(format!(
            "\"{name}\" is an existing surface id — pick a fresh name for the linked channel"
        ));
    }
    for sid in surface_ids {
        if !safe_component(sid) {
            return Err(format!("\"{sid}\" is not a safe surface id"));
        }
        if !one_to_one(sid) {
            return Err(format!(
                "\"{sid}\" is not a 1:1 surface — v1 links DM-class and terminal surfaces only"
            ));
        }
        for (other, members) in &reg.channels {
            if other != name && members.iter().any(|m| m == sid) {
                return Err(format!(
                    "\"{sid}\" is already linked into channel \"{other}\" — unlink it first"
                ));
            }
        }
    }
    let members = reg.channels.entry(name.to_string()).or_default();
    let fresh: Vec<String> = surface_ids
        .iter()
        .filter(|sid| !members.iter().any(|m| m == *sid))
        .cloned()
        .collect();
    members.extend(fresh.iter().cloned());
    save(&reg)?;
    // One-time merge: each newly linked surface's conversation material
    // (history, shared files, purpose) folds into the channel's dir, and its
    // settings entry is absorbed. The surface's own dir keeps host
    // bookkeeping (meta, replay cursors) plus a marker where its history
    // was, so a re-link never double-merges.
    for sid in &fresh {
        merge_surface_material(name, sid);
    }
    crate::channel::discord::absorb_settings(name, &fresh)
}

/// Fold one surface's conversation material into the logical channel's dir.
/// Interleaves history by `ts` (records carry the platform's own send
/// time), moves shared files, and seeds the channel's purpose from the
/// first member that has one. Best-effort by design: a partial merge loses
/// no source data (originals are renamed, never deleted).
fn merge_surface_material(name: &str, sid: &str) {
    if sid == name {
        return;
    }
    let src_dir = crate::paths::channel_dir(sid);
    let dst_dir = crate::paths::channel_dir(name);
    let _ = std::fs::create_dir_all(&dst_dir);

    let src_msgs = src_dir.join("messages.jsonl");
    let dst_msgs = dst_dir.join("messages.jsonl");
    if src_msgs.is_file() {
        let mut records: Vec<(String, String)> = Vec::new();
        for path in [&dst_msgs, &src_msgs] {
            for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
                let ts = serde_json::from_str::<serde_json::Value>(line)
                    .ok()
                    .and_then(|v| v.get("ts").and_then(|t| t.as_str()).map(String::from))
                    .unwrap_or_default();
                records.push((ts, line.to_string()));
            }
        }
        // Stable by timestamp: RFC 3339 sorts lexicographically, and equal
        // stamps keep their original relative order.
        records.sort_by(|a, b| a.0.cmp(&b.0));
        let body: String = records.into_iter().map(|(_, l)| l + "\n").collect();
        if crate::statefile::write_atomic(&dst_msgs, body.as_bytes()).is_ok() {
            let _ = std::fs::rename(&src_msgs, src_dir.join("messages.jsonl.linked"));
        }
    }

    let src_files = src_dir.join("files");
    if src_files.is_dir() {
        let dst_files = dst_dir.join("files");
        let _ = std::fs::create_dir_all(&dst_files);
        for entry in std::fs::read_dir(&src_files)
            .into_iter()
            .flatten()
            .flatten()
        {
            let to = dst_files.join(entry.file_name());
            if !to.exists() {
                let _ = std::fs::rename(entry.path(), to);
            }
        }
        let _ = std::fs::remove_dir(&src_files);
    }

    let src_purpose = src_dir.join("purpose.md");
    let dst_purpose = dst_dir.join("purpose.md");
    if src_purpose.is_file() && !dst_purpose.exists() {
        let _ = std::fs::rename(&src_purpose, &dst_purpose);
    }

    merge_store(&src_dir.join("store"), &dst_dir.join("store"));
}

/// Fold a departing surface's store into the channel's.
///
/// Linking joins two conversations into one mind, and a mind with two stores
/// is not one mind: without this the run mounts the channel's store and the
/// member's own accumulated work is simply gone from view — present on disk,
/// unreachable from the box. Entries move one by one so a name that exists
/// on both sides is preserved rather than overwritten; what could not be
/// placed stays where it is, under a marked directory, because losing a
/// worker's files to a rename is worse than leaving them somewhere findable.
fn merge_store(src: &std::path::Path, dst: &std::path::Path) {
    if !src.is_dir() {
        return;
    }
    let _ = std::fs::create_dir_all(dst);
    let mut stranded = false;
    for entry in std::fs::read_dir(src).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let target = dst.join(&name);
        if target.exists() {
            // Same name on both sides: keep the incoming one beside it rather
            // than merging directories the worker organized differently.
            let tagged = dst.join(format!("{}.linked", name.to_string_lossy()));
            if tagged.exists() || std::fs::rename(entry.path(), &tagged).is_err() {
                stranded = true;
            }
        } else if std::fs::rename(entry.path(), &target).is_err() {
            stranded = true;
        }
    }
    if stranded {
        eprintln!(
            "channel link: some of {} could not be folded into {} — it is still there",
            src.display(),
            dst.display()
        );
    } else {
        let _ = std::fs::remove_dir(src);
    }
}

/// Every channel the registry names, in slug order.
pub fn registered() -> Vec<String> {
    load().channels.keys().cloned().collect()
}

/// Would this slug collide with something that already exists? Checks the
/// registry and the record directories alike: a slug and a native id share
/// one namespace under `data/channels/`, which is exactly the collision
/// this whole mechanism exists to make impossible.
fn slug_taken(slug: &str) -> bool {
    load().channels.contains_key(slug) || crate::paths::channel_dir(slug).exists()
}

/// Give a surface a stable slug and move its record to match.
///
/// Idempotent: a surface the registry already names keeps the slug it has,
/// because a slug is minted once and never re-derived (see
/// [`crate::channel::slug`]). Returns the slug either way.
///
/// Moving the record is part of the act, not a follow-up — the registry and
/// `data/channels/` must agree, and a move that lands separately is a window
/// where they don't. Only *conversation* material travels (history, files,
/// purpose); the surface keeps its own bookkeeping — meta and replay
/// cursors are built from platform-native ids and belong to the surface, not
/// to the conversation. That is the same split linking already makes.
///
/// The slug is derived from what the listener learned about the room. This
/// is the unattended path — autoprovisioning and the home-room migration.
/// For a name the operator chose, see [`adopt_as`].
/// Should this surface be served, and as which channel?
///
/// A surface the registry names resolves to its channel. One nobody named is
/// served only if the deployment allows autoprovisioning. Fresh deployments
/// enable it explicitly; the parser fallback remains off for older configs.
/// A channel is a whole mind with its own store, memory, knowledge and skills
/// (docs/plans/one-identity-one-room.md).
///
/// This runs after the scope check, so "in scope" and "is a channel" stay
/// separate questions: an operator can widen a bot's territory without
/// every room in it becoming a governed subject.
pub fn admit(surface_id: &str) -> Option<String> {
    if let Some(slug) = in_registry(surface_id) {
        return Some(slug);
    }
    let allowed = crate::config::snapshot()
        .map(|c| c.fleet.autoprovision)
        .unwrap_or(false);
    if !allowed {
        // Once per surface: an ignored busy room would otherwise flood the log.
        static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
        let mut seen = SEEN
            .get_or_init(|| Mutex::new(HashSet::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if seen.insert(surface_id.to_string()) {
            eprintln!(
                "channel: ignoring messages from {surface_id} — no channel names it and \
                 [fleet] autoprovision is off. To serve it: roster channel add <name> {surface_id}"
            );
        }
        return None;
    }
    match adopt(surface_id) {
        Ok(slug) => {
            eprintln!("channel: autoprovisioned {surface_id} as \"{slug}\"");
            Some(slug)
        }
        Err(e) => {
            eprintln!("channel: could not autoprovision {surface_id}: {e}");
            None
        }
    }
}

pub fn adopt(surface_id: &str) -> Result<String, String> {
    if let Some(existing) = in_registry(surface_id) {
        return Ok(existing);
    }
    let meta = crate::channel::discord::channel_meta(surface_id);
    let base = crate::channel::slug::derive(surface_id, meta.as_ref());
    // The surface's own record is not a collision with itself.
    let slug = crate::channel::slug::disambiguate(&base, |s| s != surface_id && slug_taken(s));
    adopt_as(surface_id, &slug)?;
    Ok(slug)
}

/// Adopt a surface under a slug the operator picked (`roster channel add`).
///
/// Unlike [`link`], this admits group rooms: naming a room you want served
/// is not the same act as merging two conversations into one, and only the
/// latter can leak an audience into another.
pub fn adopt_as(surface_id: &str, slug: &str) -> Result<(), String> {
    if !crate::channel::slug::valid(slug) {
        return Err(format!(
            "\"{slug}\" is not a valid channel name — lowercase letters, digits and \
             single dashes, starting with a letter"
        ));
    }
    if !safe_component(surface_id) {
        return Err(format!("\"{surface_id}\" is not a safe surface id"));
    }
    if let Some(existing) = in_registry(surface_id) {
        return Err(format!(
            "surface \"{surface_id}\" already belongs to channel \"{existing}\""
        ));
    }
    if slug != surface_id && slug_taken(slug) {
        return Err(format!("\"{slug}\" already names a channel"));
    }
    let mut reg = load();
    reg.channels
        .entry(slug.to_string())
        .or_default()
        .push(surface_id.to_string());
    save(&reg)?;
    merge_surface_material(slug, surface_id);
    Ok(())
}

/// Drop a channel from the registry entirely — the removal counterpart to
/// [`adopt_as`]. Returns whether anything was there.
///
/// `unlink` detaches one surface and leaves the conversation with the rest;
/// this ends the channel. Its record is archived by the caller.
pub fn forget(slug: &str) -> Result<bool, String> {
    let mut reg = load();
    if reg.channels.remove(slug).is_none() {
        return Ok(false);
    }
    save(&reg)?;
    Ok(true)
}

/// Remove a surface from its linked channel. The channel (and its history
/// and store) stays with the remaining members — nothing is un-shared; the
/// departing surface starts over as a fresh singleton. A group left with
/// one member dissolves back to a singleton entry-free state.
pub fn unlink(surface_id: &str) -> Result<String, String> {
    let mut reg = load();
    let Some((name, members)) = reg
        .channels
        .iter_mut()
        .find(|(_, m)| m.iter().any(|s| s == surface_id))
        .map(|(n, m)| (n.clone(), m))
    else {
        return Err(format!("\"{surface_id}\" is not linked into any channel"));
    };
    members.retain(|m| m != surface_id);
    if members.len() <= 1 {
        reg.channels.remove(&name);
    }
    save(&reg)?;
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A room is reachable on its own surfaces and on nothing else. This is
    /// the invariant that keeps one room's work out of another's: a
    /// deployment that also runs Slack contributes no Slack route to a
    /// Discord-only room, however unreachable Discord happens to be.
    #[test]
    fn a_rooms_routes_are_its_own_surfaces_and_no_others() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());

        for (id, platform) in [
            ("1525", "discord"),
            ("D0BK", "slack"),
            ("1526", "discord"),
            ("D111", "slack"),
        ] {
            crate::channel::discord::write_channel_meta(
                id,
                &serde_json::json!({ "platform": platform, "class": "dm", "name": "a dm" }),
            );
        }
        link("dm-discord", &["1525".to_string()]).unwrap();
        link("dm-slack", &["D0BK".to_string()]).unwrap();

        assert_eq!(
            routes_of("dm-discord"),
            vec![("discord".to_string(), "1525".to_string())]
        );
        assert_eq!(
            primary_route("dm-slack"),
            Some(("slack".to_string(), "D0BK".to_string()))
        );

        // Linking is what makes two surfaces one conversation, so a linked
        // channel legitimately answers on both — in link order.
        link("both", &["1526".to_string(), "D111".to_string()]).unwrap();
        assert_eq!(
            routes_of("both"),
            vec![
                ("discord".to_string(), "1526".to_string()),
                ("slack".to_string(), "D111".to_string()),
            ]
        );

        // A terminal channel needs no meta — the name carries the platform.
        assert_eq!(
            primary_route("term-manas"),
            Some(("term".to_string(), "term-manas".to_string()))
        );

        // A worker with no room of its own has nowhere to answer, and so
        // nothing it could leak.
        assert!(routes_of("worker-only").is_empty());
    }

    #[test]
    fn adopt_mints_once_and_moves_only_conversation_material() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());

        crate::channel::discord::write_channel_meta(
            "1451",
            &serde_json::json!({
                "platform": "discord", "server": "rototo", "name": "general", "class": "public"
            }),
        );
        crate::channel::discord::persist_message(
            "1451",
            &serde_json::json!({ "ts": "2026-07-01T10:00:00Z", "content": "hello" }),
        );

        let slug = adopt("1451").unwrap();
        assert_eq!(slug, "discord-rototo-general");
        assert_eq!(logical_of("1451"), "discord-rototo-general");

        // Conversation material moved to the slug; surface bookkeeping did
        // not — meta is built from a native id and stays with the surface.
        let history = crate::paths::channel_dir(&slug).join("messages.jsonl");
        assert!(std::fs::read_to_string(&history).unwrap().contains("hello"));
        assert!(crate::paths::channel_meta_file("1451").is_file());
        assert!(!crate::paths::channel_meta_file(&slug).exists());

        // A renamed room keeps its slug: adopt is idempotent, and re-deriving
        // would orphan everything keyed by the old one.
        crate::channel::discord::write_channel_meta(
            "1451",
            &serde_json::json!({
                "platform": "discord", "server": "rototo", "name": "ops", "class": "public"
            }),
        );
        assert_eq!(adopt("1451").unwrap(), "discord-rototo-general");

        // A genuine twin in another server does not collide...
        crate::channel::discord::write_channel_meta(
            "1452",
            &serde_json::json!({
                "platform": "discord", "server": "acme", "name": "general", "class": "public"
            }),
        );
        assert_eq!(adopt("1452").unwrap(), "discord-acme-general");

        // ...but a true duplicate gets a suffix rather than sharing a mind.
        crate::channel::discord::write_channel_meta(
            "1453",
            &serde_json::json!({
                "platform": "discord", "server": "rototo", "name": "general", "class": "public"
            }),
        );
        assert_eq!(adopt("1453").unwrap(), "discord-rototo-general-2");
        assert_eq!(logical_of("1453"), "discord-rototo-general-2");

        // Messages arriving on the surface after adoption land in the
        // channel's file, not back under the native id.
        crate::channel::discord::persist_message(
            "1451",
            &serde_json::json!({ "ts": "2026-07-01T11:00:00Z", "content": "after" }),
        );
        assert_eq!(
            std::fs::read_to_string(&history).unwrap().lines().count(),
            2
        );

        std::env::remove_var("ROSTER_ROOT");
    }

    #[test]
    fn link_resolve_unlink_lifecycle() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());

        // Unlinked surfaces are their own singleton channels.
        assert_eq!(logical_of("term-manas-dobby"), "term-manas-dobby");
        assert_eq!(surfaces_of("term-manas-dobby"), vec!["term-manas-dobby"]);

        // A DM surface (classified by the listener) links with a terminal.
        crate::channel::discord::write_channel_meta(
            "900",
            &serde_json::json!({ "platform": "discord", "class": "dm" }),
        );
        // Pre-link history on both surfaces, out of order across them.
        crate::channel::discord::persist_message(
            "term-manas-dobby",
            &serde_json::json!({ "ts": "2026-07-01T10:00:00Z", "content": "first" }),
        );
        crate::channel::discord::persist_message(
            "900",
            &serde_json::json!({ "ts": "2026-07-01T09:00:00Z", "content": "earlier" }),
        );
        // A store the surface accumulated before it was ever linked.
        let notes = crate::paths::channel_store_dir("900").join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("kept.md"), "keep me").unwrap();

        link("manas", &["term-manas-dobby".into(), "900".into()]).unwrap();
        assert_eq!(logical_of("900"), "manas");
        assert_eq!(logical_of("term-manas-dobby"), "manas");
        assert_eq!(surfaces_of("manas"), vec!["term-manas-dobby", "900"]);

        // Histories interleaved by timestamp under the channel; originals
        // are markers now, and post-link traffic on either surface lands in
        // the channel's file. The channel is trusted (1:1 members only).
        let merged =
            std::fs::read_to_string(crate::paths::channel_dir("manas").join("messages.jsonl"))
                .unwrap();
        let posts: Vec<&str> = merged.lines().collect();
        assert!(
            posts[0].contains("earlier") && posts[1].contains("first"),
            "{merged}"
        );
        assert!(crate::paths::channel_dir("900")
            .join("messages.jsonl.linked")
            .is_file());
        // The member's store folds in too: linking makes one mind, and a
        // mind whose accumulated work is stranded in a directory no run
        // mounts is not one mind.
        assert_eq!(
            std::fs::read_to_string(crate::paths::channel_store_dir("manas").join("notes/kept.md"))
                .unwrap(),
            "keep me"
        );
        assert!(!crate::paths::channel_store_dir("900").exists());
        crate::channel::discord::persist_message(
            "900",
            &serde_json::json!({ "ts": "2026-07-01T11:00:00Z", "content": "after" }),
        );
        let merged =
            std::fs::read_to_string(crate::paths::channel_dir("manas").join("messages.jsonl"))
                .unwrap();
        assert_eq!(merged.lines().count(), 3);
        assert!(crate::channel::discord::channel_trusted("900"));
        assert!(crate::channel::discord::channel_trusted("manas"));

        // A group-shaped surface is refused; so is double-linking.
        crate::channel::discord::write_channel_meta(
            "800",
            &serde_json::json!({ "platform": "discord", "class": "public" }),
        );
        assert!(link("manas", &["800".into()]).unwrap_err().contains("1:1"));

        // Legacy meta (pre-class builds): a DM's record has no server and
        // links; a guild channel's has one and is refused.
        crate::channel::discord::write_channel_meta(
            "700",
            &serde_json::json!({ "platform": "discord", "name": "DM with jane" }),
        );
        crate::channel::discord::write_channel_meta(
            "600",
            &serde_json::json!({ "platform": "discord", "server": "acme", "name": "general" }),
        );
        link("manas", &["700".into()]).unwrap();
        assert_eq!(logical_of("700"), "manas");
        assert!(link("manas", &["600".into()]).unwrap_err().contains("1:1"));
        assert_eq!(unlink("700").unwrap(), "manas");
        assert!(link("other", &["900".into()])
            .unwrap_err()
            .contains("already linked"));

        // Unlink: the group survives while >1 member remains, then dissolves.
        assert_eq!(unlink("900").unwrap(), "manas");
        assert_eq!(logical_of("900"), "900");
        assert_eq!(logical_of("term-manas-dobby"), "term-manas-dobby");
        assert!(unlink("900").is_err());

        std::env::remove_var("ROSTER_ROOT");
    }
}
