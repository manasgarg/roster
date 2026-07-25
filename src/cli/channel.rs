//! `roster channel` — manage channels (conversations). `trust`/`untrust` is the
//! security designation (a trusted channel's non-admin participants may
//! administer, and the worker replies there without a gate; an untrusted
//! channel's are content-only). Everything else is tuning, through one uniform
//! `set <id> <key> <value>`. The Discord `/channel …` slash commands map here.

use crate::channel::discord::{self, ChannelSettings};
use crate::util::BErr;

const SET_KEYS: &str =
    "mode, memory, memory-inferred, memory-kinds, memory-retention, memory-notes, memory-chars";

/// A channel's human identity: its linked surfaces, what the listener
/// learned ("#general @ rototo", "DM with jane"), or derived for terminal
/// channels, or the bare id.
pub fn describe(channel_id: &str) -> String {
    let members = crate::channel::links::surfaces_of(channel_id);
    if members.len() > 1 {
        return format!("linked: {}", members.join(", "));
    }
    // Meta is surface-keyed — it is built from platform-native ids and stays
    // with the surface — so a channel that carries a slug reads its single
    // member's record rather than its own name.
    let meta_key = members.first().map(String::as_str).unwrap_or(channel_id);
    if let Some(meta) = discord::channel_meta(meta_key) {
        let platform = meta.get("platform").and_then(|v| v.as_str()).unwrap_or("?");
        let name = meta.get("name").and_then(|v| v.as_str()).unwrap_or("");
        return match meta.get("server").and_then(|v| v.as_str()) {
            Some(server) if !server.is_empty() => format!("{platform} #{name} @ {server}"),
            _ => format!("{platform} {name}"),
        };
    }
    if let Some(rest) = channel_id.strip_prefix("term-") {
        if let Some((user, worker)) = rest.rsplit_once('-') {
            return format!("terminal {user} ↔ {worker}");
        }
    }
    "-".into()
}

/// `roster channel add <slug> <surface-id>` — declare a room this
/// deployment serves, under a name you pick.
///
/// This is the authored counterpart to autoprovisioning: with
/// `[fleet] autoprovision = false` (the default) it is the *only* way a room
/// becomes a channel, which is what keeps a bot's invitation list from
/// minting a mind per room.
pub fn add(slug: &str, surface_id: &str) -> Result<(), BErr> {
    crate::channel::links::adopt_as(surface_id, slug)?;

    // The config directory is scaffolded, not required: a channel with no
    // spec runs on deployment policy, and that is the normal case. What the
    // file is *for* is narrowing — so it is seeded empty of grants.
    let spec = crate::paths::channel_spec_file(slug);
    if !spec.exists() {
        if let Some(dir) = spec.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(
            &spec,
            format!(
                "# Channel spec — ADMIN-ONLY. Narrows org.toml at scope \"org/{slug}\".\n\
                 # A channel may only tighten what the deployment grants, never widen it.\n\
                 slug = \"{slug}\"\n"
            ),
        )?;
        println!("created {}", spec.display());
    }

    println!("channel {slug} now serves surface {surface_id}");
    println!("  identity  {} (deployment-wide)", identity_source());
    println!("\nnext: roster channel show {slug}");
    Ok(())
}

/// Where this deployment's identity is read from — one file, every channel.
fn identity_source() -> String {
    let path = crate::paths::identity_file();
    match path.is_file() {
        true => path.display().to_string(),
        false => format!("{} (not written yet)", path.display()),
    }
}

/// Every channel this deployment knows, in one place.
///
/// Three things can make a channel real and they do not imply each other: a
/// settings row (written only when trust or mode leaves its default), a
/// registry entry (`channel add`, `link`, autoprovisioning), and a config
/// directory. Listing only the first — which is what `ls` used to do — hides
/// every channel running on defaults, including one just added.
fn known_channels() -> std::collections::BTreeMap<String, ChannelSettings> {
    // BTreeMap, not the settings map's HashMap: a listing that reorders
    // itself between invocations is hard to read and harder to diff.
    let mut map: std::collections::BTreeMap<String, ChannelSettings> =
        discord::channel_settings_all().into_iter().collect();
    let from_config = std::fs::read_dir(crate::paths::channels_config_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned());
    for slug in crate::channel::links::registered()
        .into_iter()
        .chain(from_config)
    {
        map.entry(slug).or_default();
    }
    map
}

pub fn ls(json: bool) -> Result<(), BErr> {
    let map = known_channels();
    if json {
        println!("{}", serde_json::to_string_pretty(&map)?);
        return Ok(());
    }
    if map.is_empty() {
        println!("no channels configured — add one with: roster channel add <name> <surface-id>");
        println!("until configured, every channel defaults to untrusted, mode=all");
        println!("{}", autoprovision_note());
        return Ok(());
    }
    println!("{:<22}  {:<28}  {:<9}  MODE", "CHANNEL", "WHERE", "TRUST");
    for (id, s) in map {
        println!(
            "{:<22}  {:<28}  {:<9}  {}",
            id,
            describe(&id),
            if s.trusted { "trusted" } else { "untrusted" },
            s.mode,
        );
    }
    println!("\n{}", autoprovision_note());
    println!("details: roster channel show <id>");
    Ok(())
}

/// Whether rooms nobody configured get served. Worth stating on every
/// listing: with it off, silence from a room is policy rather than a fault,
/// and that is not otherwise visible anywhere.
fn autoprovision_note() -> String {
    let on = crate::config::load()
        .map(|c| c.fleet.autoprovision)
        .unwrap_or(false);
    match on {
        true => "autoprovision on — a room this deployment can see becomes a channel on its first message ([fleet] in org.toml)".into(),
        false => "autoprovision off — only channels listed here are served; add more with: roster channel add <name> <surface-id>".into(),
    }
}

pub fn show(channel_id: &str) -> Result<(), BErr> {
    let map = known_channels();
    let s = map.get(channel_id).cloned().unwrap_or_default();
    let configured = map.contains_key(channel_id);
    println!(
        "channel   {channel_id}{}",
        if configured {
            ""
        } else {
            "   (not configured — defaults)"
        }
    );
    let described = describe(channel_id);
    if described != "-" {
        println!("where     {described}");
    }
    let members = crate::channel::links::surfaces_of(channel_id);
    if members.len() > 1 {
        println!("surfaces");
        for m in &members {
            println!("  {m:<20}  {}", describe(m));
        }
    }
    println!(
        "trust     {}",
        if s.trusted { "trusted" } else { "untrusted" }
    );
    println!(
        "mode      {:<10} (all = every message wakes the worker; mention = @mention/DM only)",
        s.mode
    );
    // A channel is a mind, so "show" owes the whole picture: its spec and
    // identity, what it is holding in the queue and at the gate, what it has
    // spent, and where its knowledge lives.
    if configured {
        println!();
        crate::cli::worker::show(channel_id, false)?;
    }
    Ok(())
}

pub fn set_trust(channel_id: &str, trusted: bool) -> Result<(), BErr> {
    // A surface id resolves to its linked channel — trust belongs to the
    // conversation, and saying so teaches the membership.
    let logical = crate::channel::links::logical_of(channel_id);
    if logical != channel_id {
        println!(
            "surface {channel_id} belongs to channel {logical}; {} {logical}",
            if trusted { "trusting" } else { "untrusting" }
        );
    }
    // Trust is a standing grant; a typo'd id must not pass silently.
    if !discord::channel_settings_all().contains_key(&logical) && describe(&logical) == "-" {
        eprintln!(
            "warning: no known channel matches \"{logical}\" — the designation is recorded \
             and applies if such a channel appears (known channels: roster channel ls)"
        );
    }
    discord::set_channel_trust(&logical, trusted)?;
    println!(
        "channel {logical} → {}",
        if trusted { "trusted" } else { "untrusted" }
    );
    Ok(())
}

/// `roster channel link <name> <surface>…` — declare that surfaces are one
/// conversation. The operator's act, from the authenticated CLI; the merge
/// of history/purpose/settings happens once, here.
pub fn link(name: &str, surfaces: &[String]) -> Result<(), BErr> {
    crate::channel::links::link(name, surfaces)?;
    let members = crate::channel::links::surfaces_of(name);
    println!("channel {name} — linked surfaces: {}", members.join(", "));
    println!(
        "one conversation now: shared history, purpose, trust, and channel store; \
         replies go to whichever surface each message arrives on"
    );
    Ok(())
}

pub fn unlink(surface_id: &str) -> Result<(), BErr> {
    let name = crate::channel::links::unlink(surface_id)?;
    println!(
        "unlinked {surface_id} from channel {name} — the channel and its material stay \
         with the remaining members; {surface_id} starts fresh as its own channel"
    );
    Ok(())
}

/// `roster channel rm <id>` — delete a channel: the settings entry is
/// dropped (back to the defaults: untrusted, mode=all), and the channel's
/// record (history, meta, cursors) and per-worker channel stores are
/// archived under the data trash, mirroring `worker rm`. A linked id fails
/// closed — unlink the members first, then remove the pieces.
pub fn rm(channel_id: &str, yes: bool) -> Result<(), BErr> {
    use crate::paths;
    if !crate::channel::links::safe_component(channel_id) {
        return Err(format!("invalid channel id \"{channel_id}\"").into());
    }
    // Refuse only a genuinely *shared* conversation. The registry names every
    // channel now, not just linked ones, so "has a registry entry" no longer
    // means "linked" — membership of more than one surface does.
    let name = crate::channel::links::logical_of(channel_id);
    if crate::channel::links::surfaces_of(&name).len() > 1 {
        return Err(format!(
            "\"{channel_id}\" is part of linked channel \"{name}\" — unlink its surfaces first \
             (roster channel show {name}), then remove them individually"
        )
        .into());
    }

    let record = paths::channel_dir(channel_id);
    let configured = discord::channel_settings_all().contains_key(channel_id);
    let store_owners: Vec<String> = crate::worker::names()
        .into_iter()
        .filter(|w| paths::worker_channel_store_dir(w, channel_id).is_dir())
        .collect();
    let registered = crate::channel::links::registered()
        .iter()
        .any(|c| c == channel_id);
    if !record.is_dir() && !configured && store_owners.is_empty() && !registered {
        return Err(
            format!("no channel \"{channel_id}\" (known channels: roster channel ls)").into(),
        );
    }

    // Refuse while the room is mid-flight. A live task would come back to a
    // partition that no longer exists, and a pending gate would resolve into
    // one — both silent, both unrecoverable by the operator who typed this.
    let live: Vec<String> = crate::work::tms::load(channel_id)
        .tasks
        .iter()
        .filter(|t| t.live())
        .map(|t| format!("{} ({})", t.id, t.state))
        .collect();
    if !live.is_empty() {
        return Err(format!(
            "{channel_id} still has live work: {} — let it finish or curate it first \
             (roster channel task ls)",
            live.join(", ")
        )
        .into());
    }
    let pending = crate::action::gate::for_worker(channel_id)
        .iter()
        .filter(|g| g.state == "pending")
        .count();
    if pending > 0 {
        return Err(format!(
            "{channel_id} has {pending} gate(s) awaiting approval — resolve them first \
             (roster server approvals ls)"
        )
        .into());
    }

    let stamp: String = crate::util::now_rfc3339()
        .chars()
        .take(19)
        .map(|c| if c == ':' { '-' } else { c })
        .collect();
    let trash = paths::data_root()
        .join("trash")
        .join(format!("channel-{channel_id}-{stamp}"));

    if !yes {
        let interactive = unsafe { libc::isatty(libc::STDIN_FILENO) } == 1;
        if !interactive {
            return Err(format!(
                "removing a channel needs confirmation — re-run with --yes: roster channel rm {channel_id} --yes"
            )
            .into());
        }
        let described = describe(channel_id);
        if described != "-" {
            println!("channel {channel_id}  ({described})");
        }
        println!(
            "this drops the channel's settings and archives its history and stores under:\n  {}",
            trash.display()
        );
        let answer = crate::credential::connect::ask("delete? [y/N] ")?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            return Err("not confirmed — nothing was removed".into());
        }
    }

    // The registry is the channel roster now, so a removal that leaves the
    // entry behind leaves the channel listed and enumerable — dispatch would
    // still walk it, and `ls` would still show it.
    if crate::channel::links::forget(channel_id)? {
        println!("dropped {channel_id} from the channel registry");
    }
    if discord::remove_channel_settings(channel_id)? {
        println!("dropped settings for {channel_id} (trust and mode revert to the defaults)");
    }
    if record.is_dir() {
        std::fs::create_dir_all(&trash)?;
        std::fs::rename(&record, trash.join("record"))?;
        println!("archived record → {}", trash.join("record").display());
    }
    for worker in &store_owners {
        std::fs::create_dir_all(&trash)?;
        let dest = trash.join(format!("store-{worker}"));
        std::fs::rename(paths::worker_channel_store_dir(worker, channel_id), &dest)?;
        println!("archived {worker}'s channel store → {}", dest.display());
    }
    println!("restore: move the directories back; delete for good: remove the trash entry");
    println!(
        "note: if a listener still shares this conversation, the channel reappears \
         (with default settings) on its next message"
    );
    Ok(())
}

/// Bare `channel set <id>`: show every key, its allowed values, and the
/// channel's current value — the same pattern as `connection add` without a
/// service.
pub fn set_help(channel_id: &str) -> Result<(), BErr> {
    let s = current_settings(channel_id);
    println!("channel {channel_id}  ({})\n", describe(channel_id));
    println!("{:<18}  {:<34}  CURRENT", "KEY", "VALUES");
    let rows = [("mode", "all | mention", s.mode.clone())];
    for (key, values, current) in rows {
        println!("{key:<18}  {values:<34}  {current}");
    }
    println!("\nset one: roster channel set {channel_id} <key> <value>");
    Ok(())
}

pub fn set(channel_id: &str, key: &str, value: &str) -> Result<(), BErr> {
    match key {
        "mode" => {
            if value != "all" && value != "mention" {
                return Err("mode must be \"all\" or \"mention\"".into());
            }
            discord::set_channel_mode(channel_id, value)?;
        }
        other => {
            return Err(format!("unknown channel setting \"{other}\" (keys: {SET_KEYS})").into())
        }
    }
    println!("channel {channel_id} → {key} {value}");
    Ok(())
}

fn current_settings(channel_id: &str) -> ChannelSettings {
    discord::channel_settings_all()
        .get(channel_id)
        .cloned()
        .unwrap_or_default()
}
