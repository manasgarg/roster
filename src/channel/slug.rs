//! Channel slugs — the stable, legible name a channel is keyed by.
//!
//! A slug keys the channel's config, its subject (`org/<slug>`), its budget
//! counters, its gate history and its data subtree. All five must agree, so a
//! slug is **minted once, at materialization, and never re-derived**: a room
//! renamed `#general` → `#ops` keeps its slug, because re-deriving would
//! orphan everything keyed by the old one. The live platform name is display
//! material, printed beside the slug, never identity.
//!
//! A deleted-and-recreated platform room is a *different* room — same name,
//! new native id, new slug. That is the property that keeps one conversation
//! from inheriting another's memory.

use serde_json::Value;

/// The longest slug we mint. Long enough for `<platform>-<server>-<room>`
/// with room to spare; short enough to stay readable in a table.
const MAX_LEN: usize = 48;

/// Names that would collide with something structural. `org` is the root
/// scope and the fleet-wide grant edge (`[grant.org]`).
const RESERVED: &[&str] = &["org"];

/// Is this a well-formed slug? Deliberately tighter than
/// [`crate::channel::links::safe_component`], which also admits `_` and `:`
/// for surface ids minted by platforms we don't control.
pub fn valid(slug: &str) -> bool {
    !RESERVED.contains(&slug)
        && (1..=MAX_LEN).contains(&slug.len())
        && slug.starts_with(|c: char| c.is_ascii_lowercase())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !slug.ends_with('-')
        && !slug.contains("--")
}

/// Lowercase, keep `[a-z0-9]`, collapse everything else to single dashes.
/// Returns an empty string when nothing survives — callers fall back to the
/// native id, which is ugly but always legal.
fn slugify(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// Join non-empty parts with dashes and clamp to `MAX_LEN` on a dash
/// boundary, so truncation never leaves a trailing fragment of a word.
fn assemble(parts: &[&str]) -> String {
    let joined = parts
        .iter()
        .map(|p| slugify(p))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if joined.len() <= MAX_LEN {
        return joined;
    }
    let cut = joined[..MAX_LEN].rfind('-').unwrap_or(MAX_LEN);
    joined[..cut].trim_end_matches('-').to_string()
}

/// The slug a surface would get, before collision handling.
///
/// Terminal surfaces are already slug-shaped and legible, so they keep their
/// own id. Everything else reads the meta a listener recorded: a guild room
/// becomes `<platform>-<server>-<room>`, a DM `<platform>-dm-<who>`. With no
/// usable meta the native id carries the name — namespaced by platform,
/// which is the collision bug `data/channels/` has today.
pub fn derive(surface_id: &str, meta: Option<&Value>) -> String {
    if surface_id.starts_with("term-") && valid(surface_id) {
        return surface_id.to_string();
    }
    let get = |key: &str| -> String {
        meta.and_then(|m| m.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let platform = {
        let p = get("platform");
        if p.is_empty() {
            "channel".to_string()
        } else {
            p
        }
    };
    let name = get("name");
    // The part that tells this room from every other room on the platform.
    // The platform prefix alone never qualifies — two nameless Slack DMs
    // would both slugify to `slack-dm` and collide on their first day.
    let tail = if get("class") == "dm" {
        // "DM with jane" is the whole meta a DM gets; the leading words are
        // noise once `dm` is in the slug.
        let who = name.strip_prefix("DM with ").unwrap_or(&name).trim();
        match slugify(who).is_empty() {
            true => String::new(),
            false => assemble(&["dm", who]),
        }
    } else {
        assemble(&[&get("server"), &name])
    };
    // No distinguishing meta — a DM with no username, or a room whose name
    // is all emoji — lands on the native id, namespaced by platform. Ugly,
    // always unique, and it is the collision bug `data/channels/` has today.
    let candidate = match tail.is_empty() {
        true => assemble(&[&platform, surface_id]),
        false => assemble(&[&platform, &tail]),
    };
    match valid(&candidate) {
        true => candidate,
        false => assemble(&[&platform, surface_id]),
    }
}

/// The first free slug in the `base`, `base-2`, `base-3`, … series.
///
/// First-come keeps the bare slug. Because slugs are immutable, a suffix once
/// assigned never migrates — two rooms called `#general` in different servers
/// already differ by server, so this only fires on genuine twins.
pub fn disambiguate(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) && valid(base) {
        return base.to_string();
    }
    for n in 2..1000 {
        let suffix = format!("-{n}");
        // Keep room for the suffix rather than overflowing MAX_LEN.
        let trimmed = if base.len() + suffix.len() > MAX_LEN {
            base[..MAX_LEN - suffix.len()].trim_end_matches('-')
        } else {
            base
        };
        let candidate = format!("{trimmed}{suffix}");
        if valid(&candidate) && !taken(&candidate) {
            return candidate;
        }
    }
    // 998 collisions on one base is not a real deployment; stop rather than
    // loop, and stay well-formed on the way out.
    let trimmed = &base[..base.len().min(MAX_LEN - 2)];
    format!("{}-x", trimmed.trim_end_matches('-'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validity_rules() {
        assert!(valid("discord-rototo-general"));
        assert!(valid("term-manas"));
        assert!(valid("a"));
        // Reserved, empty, and structural mistakes.
        assert!(!valid("org"));
        assert!(!valid(""));
        assert!(!valid("Discord-General"), "uppercase is not a slug");
        assert!(!valid("2general"), "must start with a letter");
        assert!(!valid("general-"), "no trailing dash");
        assert!(!valid("a--b"), "no doubled dashes");
        assert!(!valid("term_manas"), "underscore is a surface-id charset");
        assert!(!valid(&"a".repeat(MAX_LEN + 1)));
    }

    #[test]
    fn derives_from_listener_meta() {
        let guild = json!({
            "platform": "discord", "server": "rototo", "name": "general", "class": "public"
        });
        assert_eq!(derive("1451", Some(&guild)), "discord-rototo-general");

        let dm = json!({
            "platform": "discord", "name": "DM with manas_the_user", "class": "dm"
        });
        assert_eq!(derive("1525", Some(&dm)), "discord-dm-manas-the-user");

        // Slack DMs record no name at all.
        let bare_dm = json!({ "platform": "slack", "class": "dm" });
        assert_eq!(derive("D01", Some(&bare_dm)), "slack-d01");

        // Punctuation collapses; the platform always leads.
        let noisy = json!({
            "platform": "discord", "server": "Acme Corp!", "name": "#eng — standup"
        });
        assert_eq!(derive("77", Some(&noisy)), "discord-acme-corp-eng-standup");
    }

    #[test]
    fn falls_back_to_the_native_id() {
        // No meta at all, and a name that slugifies to nothing.
        assert_eq!(derive("1451", None), "channel-1451");
        let emoji = json!({ "platform": "discord", "server": "rototo", "name": "🔥🔥" });
        assert_eq!(derive("1451", Some(&emoji)), "discord-rototo");
        let nameless = json!({ "platform": "discord" });
        assert_eq!(derive("1451", Some(&nameless)), "discord-1451");
    }

    #[test]
    fn terminal_surfaces_keep_their_own_id() {
        assert_eq!(derive("term-manas", None), "term-manas");
        assert_eq!(derive("term-manas-dobby", None), "term-manas-dobby");
    }

    #[test]
    fn long_names_truncate_on_a_dash_boundary() {
        let long = json!({
            "platform": "discord",
            "server": "engineering",
            "name": "quarterly planning and roadmap review discussion",
        });
        let slug = derive("1", Some(&long));
        assert!(slug.len() <= MAX_LEN, "{slug}");
        assert!(valid(&slug), "{slug}");
        assert!(slug.starts_with("discord-engineering-quarterly"), "{slug}");
        // Truncation lands between words, never mid-word.
        assert!(!slug.ends_with('-'));
    }

    #[test]
    fn disambiguation_is_first_come() {
        let used = ["discord-rototo-general"];
        let taken = |s: &str| used.contains(&s);
        assert_eq!(
            disambiguate("discord-rototo-general", taken),
            "discord-rototo-general-2"
        );
        assert_eq!(
            disambiguate("discord-rototo-ops", taken),
            "discord-rototo-ops"
        );

        // Consecutive twins keep counting rather than reusing a suffix.
        let two = ["discord-dm-jane", "discord-dm-jane-2"];
        assert_eq!(
            disambiguate("discord-dm-jane", |s| two.contains(&s)),
            "discord-dm-jane-3"
        );

        // A base at the length limit still leaves room for its suffix.
        let long = "a".repeat(MAX_LEN);
        let out = disambiguate(&long, |s| s == long);
        assert!(out.len() <= MAX_LEN, "{out}");
        assert!(valid(&out), "{out}");
        assert!(out.ends_with("-2"), "{out}");
    }

    #[test]
    fn reserved_names_never_survive_derivation() {
        // A server literally named "org" cannot produce the reserved slug,
        // because the platform prefix always leads.
        let m = json!({ "platform": "discord", "name": "org" });
        assert_ne!(derive("1", Some(&m)), "org");
        assert!(valid(&derive("1", Some(&m))));
    }
}
