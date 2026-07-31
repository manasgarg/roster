//! `roster init` — initialize a deployment: the XDG config/data/state roots
//! and a starter org.toml. Idempotent; never overwrites an existing file.

use crate::paths;
use crate::util::BErr;

const STARTER_ORG: &str = r#"# Roster org config — ADMIN-ONLY. Applies to every channel (scope "org").
# A channel may narrow this in channels/<slug>/channel.toml; it can never
# widen it. Config loads live: check edits with `roster server validate`.

# pi + the box extensions are baked into the box image, which the server
# pulls automatically (ghcr.io/manasgarg/roster-box:latest). Overrides, for
# developers iterating on the image or the engine:
# [engine]
# image = "roster-box"      # a locally built image (docker build -t roster-box -f box/Dockerfile .)
# dir = "/path/to/roster"   # mount a checkout over the baked engine

# This deployment is one identity — identity.md beside this file, speaking on
# every surface. A second persona is a second deployment (its own ROSTER_ROOT),
# never a second identity here.
[fleet]
# A room becomes a channel on its first message. Set this to false to admit
# rooms explicitly with: roster channel add <name> <surface-id>
autoprovision = true

# Egress grants shared by every channel, e.g.:
# [[grant]]
# name = "web-fetch"
# match = { host = "*", method = "GET" }
# verdict = "allow"

# The built-in actions are available out of the box. "auto" actions below
# are local, bounded operations. External communication starts at "gate";
# replies into a trusted channel are promoted to auto by the gateway, while
# replies into an untrusted room still require approval.
[[action]]
name = "message-user"
executor = "message-user"
trust = "auto"

[[action]]
name = "discord-send"
executor = "discord"
trust = "gate"

[[action]]
name = "slack-send"
executor = "slack"
trust = "gate"

[[action]]
name = "email-send"
executor = "email"
trust = "gate"
wake_on_resolve = true

[[action]]
name = "purpose-edit"
executor = "purpose"
trust = "gate"

[[action]]
name = "file-task"
executor = "task"
trust = "auto"

[[action]]
name = "set-tasks"
executor = "task"
trust = "auto"

[[action]]
name = "term-send"
executor = "term"
trust = "auto"

[[action]]
name = "file-update"
executor = "self"
trust = "auto"

[[action]]
name = "skill-push"
executor = "skills"
trust = "auto"

[[action]]
name = "repo-push"
executor = "knowledge"
trust = "auto"

# Ordinary knowledge updates are bounded and recoverable. A bulk deletion is
# not, so it always goes through the desk.
[[trust]]
intent = "repo-push"
match = { confirm_bulk_delete = "yes" }
level = "gate"

# Egress actions, the trust ladder, and budgets ([budget] +
# [[budget.limit]]) — full reference and worked examples:
# docs/configuration.md in the roster repo
# (https://github.com/manasgarg/roster).
"#;

/// A deliberately minimal identity: a name, and the fact of being a digital
/// worker. Everything else is shaped later — by the admin editing this file,
/// or by a gated proposal. Operating principles live in the runtime policy,
/// not here.
///
/// There is exactly one of these per deployment
/// (docs/plans/one-identity-one-room.md). Every channel speaks as this.
const STARTER_IDENTITY: &str = r#"# elf

Your name is elf. You're a colleague made of software, not a human. That's all
that's fixed about you. The rest of who you are takes shape through the work you
do and the people you do it with.
"#;

fn dirs() -> [(&'static str, std::path::PathBuf); 10] {
    [
        ("config", paths::config_root()),
        ("config/channels", paths::channels_config_dir()),
        ("config/connections", paths::connections_dir()),
        ("data", paths::data_root()),
        ("data/vault", paths::vault_dir()),
        ("data/channels", paths::channels_dir()),
        ("state", paths::state_root()),
        ("state/runs", paths::runs_dir()),
        ("state/locks", paths::locks_dir()),
        ("state/identity", paths::identity_dir()),
    ]
}

/// Bring the deployment roots into existence, quietly — called on every
/// command, so there is no first-run ceremony: install → `roster talk` → go.
/// Idempotent, cheap on the happy path, and it never overwrites an existing
/// file.
pub fn ensure() -> Result<(), BErr> {
    for (_, dir) in dirs() {
        if !dir.exists() {
            std::fs::create_dir_all(&dir)?;
        }
    }
    let org = paths::org_file();
    if !org.exists() {
        std::fs::write(&org, STARTER_ORG)?;
        seed_identity()?;
        eprintln!(
            "roster: initialized a fresh deployment (org.toml at {})",
            org.display()
        );
    }
    Ok(())
}

/// Write the starter identity — but only into a deployment that has none of
/// its own anywhere.
///
/// This runs on a path reached by every command, and the deployment identity
/// *outranks* the per-worker files it is replacing. Seeding unconditionally
/// would therefore rename a live worker to "elf" on its next command, with
/// no edit and no warning. Tie it to a genuinely fresh deployment instead:
/// an existing one gets its identity from the home-room migration, which is
/// explicit about what it moves.
fn seed_identity() -> Result<(), BErr> {
    let identity = paths::identity_file();
    if identity.exists() || existing_worker_identity() {
        return Ok(());
    }
    std::fs::write(&identity, STARTER_IDENTITY)?;
    Ok(())
}

/// Does any worker already have an identity of its own? Their existence is
/// what makes a deployment pre-migration rather than fresh.
fn existing_worker_identity() -> bool {
    std::fs::read_dir(paths::workers_dir())
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.path().join("identity.md").is_file() || e.path().join("charter.md").is_file())
}

/// The loud explicit form — harmless, kept for muscle memory and scripts.
pub fn run() -> Result<(), BErr> {
    for (label, dir) in dirs() {
        if !dir.exists() {
            std::fs::create_dir_all(&dir)?;
            println!("created {label:<15} {}", dir.display());
        }
    }
    let org = paths::org_file();
    if org.exists() {
        println!("kept    {:<15} {}", "org.toml", org.display());
    } else {
        std::fs::write(&org, STARTER_ORG)?;
        println!("created {:<15} {}", "org.toml", org.display());
    }
    let identity = paths::identity_file();
    let had_identity = identity.exists();
    seed_identity()?;
    match (had_identity, identity.exists()) {
        (true, _) => println!("kept    {:<15} {}", "identity.md", identity.display()),
        (false, true) => println!("created {:<15} {}", "identity.md", identity.display()),
        // Left alone on purpose: this deployment still has per-worker
        // identities, and the migration is what folds them into one.
        (false, false) => println!(
            "skipped {:<15} {} (workers still hold their own)",
            "identity.md",
            identity.display()
        ),
    }
    println!(
        "\nnext: edit {} (grants, actions, budgets) and {} (who this deployment is), then\n  \
         roster connection add anthropic          (a model credential — every run needs one)\n  \
         roster connection add discord            (the bot, and its listener)\n  \
         message the bot                           (the room becomes a channel automatically)\n  \
         roster server validate\n  \
         roster server start",
        org.display(),
        identity.display()
    );
    println!(
        "tip: `git init {}` gives your governance config a reviewable history",
        paths::config_root().display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_init_enables_channel_autoprovisioning() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());

        ensure().unwrap();
        let org = std::fs::read_to_string(paths::org_file()).unwrap();
        let parsed: toml::Value = toml::from_str(&org).unwrap();
        assert_eq!(
            parsed["fleet"]["autoprovision"].as_bool(),
            Some(true),
            "fresh deployments should serve a room on its first message"
        );
        let actions = parsed["action"].as_array().unwrap();
        for expected in [
            "message-user",
            "discord-send",
            "slack-send",
            "email-send",
            "purpose-edit",
            "file-task",
            "set-tasks",
            "term-send",
            "file-update",
            "skill-push",
            "repo-push",
        ] {
            assert!(
                actions.iter().any(|a| a["name"].as_str() == Some(expected)),
                "fresh deployments should grant the built-in {expected} action"
            );
        }
        let trust = parsed["trust"].as_array().unwrap();
        assert!(trust.iter().any(|rule| {
            rule["intent"].as_str() == Some("repo-push")
                && rule["level"].as_str() == Some("gate")
                && rule["match"]["confirm_bulk_delete"].as_str() == Some("yes")
        }));

        // Initialization remains idempotent and never changes an operator's
        // explicit choice.
        std::fs::write(paths::org_file(), "[fleet]\nautoprovision = false\n").unwrap();
        ensure().unwrap();
        assert_eq!(
            std::fs::read_to_string(paths::org_file()).unwrap(),
            "[fleet]\nautoprovision = false\n"
        );

        std::env::remove_var("ROSTER_ROOT");
    }

    /// The deployment identity outranks the per-worker files, so seeding it
    /// into a deployment that still has workers would rename a live worker
    /// to "elf" with no edit and no warning. `ensure()` runs on every
    /// command, which makes that a one-keystroke accident rather than a
    /// hypothetical.
    #[test]
    fn seeding_never_overrides_a_deployment_that_still_has_workers() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());

        // A pre-migration deployment: a worker with its own identity.
        let worker = paths::worker_dir("dobby");
        std::fs::create_dir_all(&worker).unwrap();
        std::fs::write(worker.join("identity.md"), "# dobby\n").unwrap();

        seed_identity().unwrap();
        assert!(
            !paths::identity_file().exists(),
            "seeding must not silently outrank a live worker's identity"
        );

        // A fresh deployment gets one.
        let fresh = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", fresh.path());
        std::fs::create_dir_all(paths::config_root()).unwrap();
        seed_identity().unwrap();
        assert!(paths::identity_file().is_file());

        // And an existing one is never clobbered.
        std::fs::write(paths::identity_file(), "# mine\n").unwrap();
        seed_identity().unwrap();
        assert_eq!(
            std::fs::read_to_string(paths::identity_file()).unwrap(),
            "# mine\n"
        );

        std::env::remove_var("ROSTER_ROOT");
    }
}
