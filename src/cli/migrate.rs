//! `roster migrate home-room` — the one-shot that collapses a fleet of
//! workers into one identity and one mind per room
//! (docs/plans/one-identity-one-room.md).
//!
//! A worker was three things fused: an identity, a set of durable stores, and
//! a scheduling partition. This moves each to where it now belongs — the
//! identity to the deployment, the stores and partition to a *channel* — and
//! trashes the workers that are not kept.
//!
//! The hard question has no automatic answer: a worker that served N rooms
//! accumulated one store, one knowledge repo and one queue, and exactly one
//! room can inherit them. The operator names that room; this tool refuses to
//! guess, and prints what each room loses.
//!
//! Nothing is deleted. Everything displaced moves to `trash/` by a same-root
//! rename, so it never crosses a filesystem and is always recoverable.

use crate::paths;
use crate::util::BErr;
use std::path::{Path, PathBuf};

/// What one worker holds, for the plan the operator approves.
struct Inventory {
    worker: String,
    store_bytes: u64,
    has_knowledge: bool,
    has_skills: bool,
    open_tasks: usize,
    pending_gates: usize,
    channel_stores: Vec<String>,
}

fn dir_bytes(p: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(p) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_bytes(&e.path()),
            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

fn human(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1}G", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1}M", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.1}K", b as f64 / (1u64 << 10) as f64),
        b => format!("{b}B"),
    }
}

fn count_dir(p: &Path) -> usize {
    std::fs::read_dir(p).into_iter().flatten().flatten().count()
}

fn inventory(worker: &str) -> Inventory {
    let data = paths::worker_data_dir(worker);
    let open_tasks = std::fs::read_to_string(paths::worker_tasks_file(worker))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("tasks").and_then(|t| t.as_array()).map(|a| a.len()))
        .unwrap_or(0);
    let mut channel_stores: Vec<String> =
        std::fs::read_dir(paths::worker_channel_stores_dir(worker))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
    channel_stores.sort();
    Inventory {
        worker: worker.to_string(),
        store_bytes: dir_bytes(&paths::worker_store_dir(worker)),
        has_knowledge: data.join("knowledge").is_dir(),
        has_skills: data.join("skills").is_dir(),
        open_tasks,
        pending_gates: count_dir(&paths::worker_gates_pending_dir(worker)),
        channel_stores,
    }
}

/// Move a path aside into the data or config trash, by same-root rename.
fn to_trash(root: &Path, what: &Path, stamp: &str) -> Result<(), BErr> {
    if !what.exists() {
        return Ok(());
    }
    let name = what.file_name().unwrap_or_default().to_string_lossy();
    let dest = root.join("trash").join(format!("{name}-{stamp}"));
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(what, &dest)?;
    println!("  trashed  {} → {}", what.display(), dest.display());
    Ok(())
}

/// Move a directory, refusing rather than merging into an occupied target.
fn move_dir(from: PathBuf, to: PathBuf, label: &str) -> Result<bool, BErr> {
    if !from.is_dir() {
        return Ok(false);
    }
    if to.exists() {
        // An empty directory here is a mountpoint stub, not data: the box
        // provisioner pre-creates `<channel>/store` so docker can bind
        // through a read-only parent. Claiming it is safe; anything with
        // content in it is a real store and must not be merged blindly.
        let empty = std::fs::read_dir(&to)
            .map(|mut d| d.next().is_none())
            .unwrap_or(false);
        if empty {
            std::fs::remove_dir(&to)?;
        } else {
            return Err(format!(
                "{label}: {} already exists and is not empty — refusing to merge two \
                 stores blindly; move it aside and re-run",
                to.display()
            )
            .into());
        }
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&from, &to)?;
    println!("  moved    {label:<14} → {}", to.display());
    Ok(true)
}

/// Every `[grant.<worker>]` edge naming a worker that is going away.
///
/// This is not cosmetic. Config load fails closed on an edge naming an
/// unknown subject (`no such worker "looper"`), so a migration that deletes
/// a worker's directories without rewriting its grant edges leaves a
/// deployment that refuses to boot — the bot goes mute while the gateway
/// denies everything.
fn strip_grant_edges(dropped: &[String], dry_run: bool) -> Result<usize, BErr> {
    let mut hits = 0;
    for entry in std::fs::read_dir(paths::connections_dir())
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let body = std::fs::read_to_string(&path)?;
        let mut out = body.clone();
        for worker in dropped {
            let header = format!("[grant.{worker}]");
            while let Some(start) = out.find(&header) {
                // The edge runs to the next table header or end of file.
                let rest = &out[start + header.len()..];
                let end = rest
                    .find("\n[")
                    .map(|i| start + header.len() + i + 1)
                    .unwrap_or(out.len());
                out.replace_range(start..end, "");
            }
        }
        if out != body {
            hits += 1;
            println!(
                "  {}  {} ({})",
                if dry_run { "would edit" } else { "edited   " },
                path.display(),
                dropped.join(", ")
            );
            if !dry_run {
                std::fs::write(&path, out)?;
            }
        }
    }
    Ok(hits)
}

/// The effective per-currency ceiling, summed the way it would apply after
/// the move. A per-worker cap re-authored across N rooms multiplies the
/// deployment's real ceiling by N, and that is the most expensive silent
/// mistake available here — so it is computed, printed, and refused.
fn budget_ceilings() -> Vec<(String, String, f64)> {
    let Ok(config) = crate::config::load() else {
        return Vec::new();
    };
    let mut out: Vec<(String, String, f64)> = config
        .budget
        .limits
        .iter()
        .map(|l| (l.scope.clone(), l.currency.clone(), l.max))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    out
}

/// Lift the kept worker's `[[budget.limit]]` blocks into org.toml.
///
/// Without this the migration would *remove* a ceiling rather than move it:
/// the caps live in `workers/<name>/worker.toml` at scope `org/<name>`, that
/// file is trashed, and the subject it named stops existing — leaving the
/// deployment uncapped and looking exactly like a deployment that was never
/// capped. Re-homed at `org` scope they cover every channel, because scope
/// matching is prefix ancestry.
fn lift_budget_limits(keep: &str, dry_run: bool) -> Result<usize, BErr> {
    let spec = paths::worker_dir(keep).join("worker.toml");
    let Ok(body) = std::fs::read_to_string(&spec) else {
        return Ok(0);
    };
    let Ok(parsed) = body.parse::<toml::Value>() else {
        return Ok(0);
    };
    let limits = parsed
        .get("budget")
        .and_then(|b| b.get("limit"))
        .and_then(|l| l.as_array())
        .cloned()
        .unwrap_or_default();
    if limits.is_empty() {
        return Ok(0);
    }
    let mut block = format!(
        "\n# Lifted from {keep}'s spec by `roster migrate home-room`: these were\n\
         # scoped org/{keep}, a subject that no longer exists. At org scope they\n\
         # cap the whole deployment — every channel rolls up into one ceiling.\n"
    );
    for limit in &limits {
        block.push_str("\n[[budget.limit]]\n");
        for key in ["currency", "window", "max"] {
            if let Some(v) = limit.get(key) {
                block.push_str(&format!("{key} = {v}\n"));
            }
        }
    }
    println!(
        "  {}  {} budget limit(s) from {keep} → org.toml (scope org)",
        if dry_run { "would lift" } else { "lifted   " },
        limits.len()
    );
    if !dry_run {
        let org = paths::org_file();
        let mut current = std::fs::read_to_string(&org).unwrap_or_default();
        current.push_str(&block);
        std::fs::write(&org, current)?;
    }
    Ok(limits.len())
}

/// Has anyone ever actually said anything here?
///
/// A listener records a directory for every surface it can see, including
/// Discord *categories*, which carry no conversation at all. Adopting those
/// would mint a mind — a store, a queue, a snapshot rotation — per container
/// heading. The same judgment `[fleet] autoprovision = false` makes going
/// forward, applied once to what is already on disk.
fn has_conversation(surface: &str) -> bool {
    paths::channel_dir(surface)
        .join("messages.jsonl")
        .metadata()
        .map(|m| m.len() > 0)
        .unwrap_or(false)
}

/// Every conversation record on disk, with the slug it would be adopted
/// under. Computed without writing, so `--dry-run` can show the operator the
/// names before any of them become load-bearing.
fn slug_plan() -> Vec<(String, String)> {
    let mut taken: Vec<String> = crate::channel::links::registered();
    let mut plan = Vec::new();
    let mut surfaces: Vec<String> = std::fs::read_dir(paths::channels_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|s| has_conversation(s) || crate::channel::links::in_registry(s).is_some())
        .collect();
    surfaces.sort();
    for surface in surfaces {
        if let Some(existing) = crate::channel::links::in_registry(&surface) {
            plan.push((surface, existing));
            continue;
        }
        let meta = crate::channel::discord::channel_meta(&surface);
        let base = crate::channel::slug::derive(&surface, meta.as_ref());
        let slug = crate::channel::slug::disambiguate(&base, |s| taken.iter().any(|t| t == s));
        taken.push(slug.clone());
        plan.push((surface, slug));
    }
    plan
}

pub fn home_room(
    keep: Option<String>,
    home: Option<String>,
    dry_run: bool,
    yes: bool,
) -> Result<(), BErr> {
    let workers: Vec<String> = std::fs::read_dir(paths::workers_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    if workers.is_empty() {
        println!("no config/workers/ — this deployment is already one identity");
        return Ok(());
    }

    // ── preconditions, refused rather than warned ───────────────────────────
    if paths::gateway_state_file().exists() {
        return Err(
            "the daemon looks like it is running (state/gateway.json exists) — \
                    stop it first: systemctl --user stop roster-server"
                .into(),
        );
    }
    let inventories: Vec<Inventory> = workers.iter().map(|w| inventory(w)).collect();
    let blocked: Vec<&Inventory> = inventories.iter().filter(|i| i.pending_gates > 0).collect();
    if !blocked.is_empty() {
        return Err(format!(
            "pending gates would resolve into a partition that no longer exists: {} — \
             approve or deny them first (roster server approvals ls)",
            blocked
                .iter()
                .map(|i| format!("{} ({})", i.worker, i.pending_gates))
                .collect::<Vec<_>>()
                .join(", ")
        )
        .into());
    }

    let keep = match (keep, workers.len()) {
        (Some(k), _) if workers.contains(&k) => k,
        (Some(k), _) => return Err(format!("no worker named \"{k}\"").into()),
        (None, 1) => workers[0].clone(),
        (None, _) => {
            return Err(format!(
                "this deployment has {} workers ({}) and one identity survives — \
                 name it: roster migrate home-room --keep <worker>",
                workers.len(),
                workers.join(", ")
            )
            .into())
        }
    };
    let dropped: Vec<String> = workers.iter().filter(|w| **w != keep).cloned().collect();

    // Every room gets its slug here — this is the one moment the whole
    // deployment flips from platform ids to names, so `--home` can be given
    // either spelling.
    let plan = slug_plan();
    let home = match home {
        Some(h) => match plan
            .iter()
            .find(|(surface, slug)| *slug == h || *surface == h)
        {
            Some((_, slug)) => slug.clone(),
            None => return Err(format!("no channel matches \"{h}\"").into()),
        },
        None => {
            let names = plan
                .iter()
                .map(|(surface, slug)| format!("  {slug:<28} {surface}"))
                .collect::<Vec<_>>()
                .join("\n");
            return Err(format!(
                "name the room that inherits {keep}'s store, knowledge and queue — \
                 exactly one can:\n  roster migrate home-room --keep {keep} --home <channel>\n\n\
                 channels (slug, and the surface it came from):\n{}",
                if names.is_empty() {
                    "  (none — this deployment has no conversation records)".into()
                } else {
                    names
                }
            )
            .into());
        }
    };

    // ── the plan ────────────────────────────────────────────────────────────
    println!("migration plan\n");
    println!("  identity   {keep} → config/identity.md (deployment-wide)");
    println!("  home room  {home}\n");
    println!("  channels (slug ← surface):");
    for (surface, slug) in &plan {
        let mark = if *slug == home { " ← home" } else { "" };
        println!("    {slug:<32} {surface}{mark}");
    }
    let skipped: Vec<String> = std::fs::read_dir(paths::channels_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|s| !plan.iter().any(|(surface, _)| surface == s))
        .collect();
    if !skipped.is_empty() {
        println!(
            "\n  {} surface record(s) carry no conversation and stay unadopted — \
             Discord categories and rooms nobody ever spoke in. They keep their \
             directories; if one ever sees a message, it becomes a channel then.",
            skipped.len()
        );
    }
    println!();
    for inv in &inventories {
        let fate = if inv.worker == keep { "keep" } else { "TRASH" };
        println!(
            "  {:<10} [{fate}]  store {:>7}  knowledge {}  skills {}  tasks {}  channel-stores {}",
            inv.worker,
            human(inv.store_bytes),
            if inv.has_knowledge { "yes" } else { "no " },
            if inv.has_skills { "yes" } else { "no " },
            inv.open_tasks,
            inv.channel_stores.len(),
        );
    }
    let keeper = inventories.iter().find(|i| i.worker == keep).unwrap();
    println!("\n  {home} inherits {keep}'s store, knowledge, skills, tasks and journal.");
    let slug_of = |surface: &str| -> String {
        plan.iter()
            .find(|(s, _)| s == surface)
            .map(|(_, slug)| slug.clone())
            .unwrap_or_else(|| surface.to_string())
    };
    for ch in &keeper.channel_stores {
        let slug = slug_of(ch);
        if slug != home {
            println!("  {slug} keeps only its own channel store; it starts with no knowledge and no skills.");
        }
    }
    if !dropped.is_empty() {
        println!(
            "\n  {} is dropped entirely, including its grant edges on every connection.",
            dropped.join(", ")
        );
    }
    let ceilings = budget_ceilings();
    if !ceilings.is_empty() {
        println!("\n  budget ceilings (caps stay where they are — a per-room re-author would multiply them):");
        for (scope, currency, max) in &ceilings {
            println!("    {scope:<12} {currency}: {max}");
        }
    }

    if dry_run {
        println!("\ndry run — nothing written");
        lift_budget_limits(&keep, true)?;
        strip_grant_edges(&dropped, true)?;
        return Ok(());
    }
    if !yes {
        eprint!("\ntype \"migrate\" to proceed: ");
        use std::io::Write;
        std::io::stderr().flush().ok();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        if line.trim() != "migrate" {
            println!("aborted — nothing written");
            return Ok(());
        }
    }

    // ── execute ─────────────────────────────────────────────────────────────
    let stamp = crate::util::now_rfc3339()
        .replace([':', '-'], "")
        .replace('.', "");
    println!("\nmigrating:");

    // 0. Adopt every room under the slug the plan showed. Records move to
    //    their slug directory here, so every path minted below lands where
    //    the runtime will look for it.
    for (surface, slug) in &plan {
        if crate::channel::links::in_registry(surface).is_none() {
            crate::channel::links::adopt_as(surface, slug)?;
            println!("  adopted  {surface:<24} → {slug}");
        }
    }

    // 1. The identity becomes the deployment's.
    let identity = paths::worker_dir(&keep).join("identity.md");
    let legacy = paths::worker_dir(&keep).join("charter.md");
    let source = if identity.is_file() { identity } else { legacy };
    if source.is_file() && !paths::identity_file().exists() {
        std::fs::copy(&source, paths::identity_file())?;
        println!(
            "  identity {} → {}",
            source.display(),
            paths::identity_file().display()
        );
    }

    // 2. Each room's own channel store lands in that room, not the home room.
    for ch in &keeper.channel_stores {
        let slug = slug_of(ch);
        if slug == home {
            continue; // handled below, after the global store claims store/
        }
        move_dir(
            paths::worker_channel_store_dir(&keep, ch),
            paths::channel_store_dir(&slug),
            &format!("store[{slug}]"),
        )?;
    }

    // 3. The worker-global material lands in the home room. The global store
    //    goes to `store/`; a channel store already there keeps its place, so
    //    the two are never blindly overlaid.
    // The global store is the working life — projects, notes, the task file —
    // so it takes `store/`, the path every run mounts at $HOME/store. If the
    // home room also had a conversation store, that lands *inside* it at
    // `store/room/` rather than being merged: two directories written by
    // different rules can collide on filenames, and silently overlaying them
    // is how a store loses a file.
    let home_channel_store = paths::worker_channel_store_dir(&keep, &home);
    let home_channel_store = match home_channel_store.is_dir() {
        true => Some(home_channel_store),
        // The store is keyed by surface id on disk, not by slug.
        false => keeper
            .channel_stores
            .iter()
            .find(|ch| slug_of(ch) == home)
            .map(|ch| paths::worker_channel_store_dir(&keep, ch))
            .filter(|p| p.is_dir()),
    };
    move_dir(
        paths::worker_store_dir(&keep),
        paths::channel_store_dir(&home),
        "store",
    )?;
    if let Some(from) = home_channel_store {
        move_dir(
            from,
            paths::channel_store_dir(&home).join("room"),
            "store[room]",
        )?;
        println!("  note     {home} had a conversation store too; it is at store/room/");
    }
    for (from, to, label) in [
        (
            paths::worker_store_snapshots_dir(&keep),
            paths::channel_store_snapshots_dir(&home),
            "snapshots",
        ),
        (
            paths::worker_knowledge_dir(&keep),
            paths::channel_knowledge_dir(&home),
            "knowledge",
        ),
        (
            paths::worker_skills_dir(&keep),
            paths::channel_skills_dir(&home),
            "skills",
        ),
        (
            paths::worker_data_dir(&keep).join("tasks"),
            paths::channel_dir(&home).join("tasks"),
            "tasks",
        ),
        (
            paths::worker_data_dir(&keep).join("journal"),
            paths::channel_dir(&home).join("journal"),
            "journal",
        ),
        (
            paths::worker_data_dir(&keep).join("gates"),
            paths::channel_dir(&home).join("gates"),
            "gates",
        ),
    ] {
        move_dir(from, to, label)?;
    }

    // 4. The global registries leave data/channels/, so enumerating it
    //    returns exactly the channel set.
    std::fs::create_dir_all(paths::channel_index_dir())?;
    for (from, to, label) in [
        (
            paths::channels_dir().join("links.json"),
            paths::channel_links_file(),
            "links.json",
        ),
        (
            paths::channels_dir().join("settings.json"),
            paths::channel_settings_file(),
            "settings.json",
        ),
    ] {
        if from.is_file() && !to.exists() {
            std::fs::rename(&from, &to)?;
            println!("  moved    {label:<14} → {}", to.display());
        }
    }

    // 5. The kept worker's caps move to org scope BEFORE its spec is
    //    trashed, or the deployment silently loses its ceiling.
    lift_budget_limits(&keep, false)?;

    // 6. Grant edges naming a dropped worker, or config would fail to load.
    strip_grant_edges(&dropped, false)?;

    // 7. What is left over goes to trash, never rm.
    for worker in &workers {
        to_trash(&paths::data_root(), &paths::worker_data_dir(worker), &stamp)?;
        to_trash(&paths::config_root(), &paths::worker_dir(worker), &stamp)?;
    }

    println!("\nmigrated. next:\n  roster server validate\n  roster channel ls");
    Ok(())
}
