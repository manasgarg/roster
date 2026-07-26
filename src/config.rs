//! Live config. `org.toml` + `workers/*/worker.toml` parse straight into the
//! gateway's OWN types (schema::Policy, budget::BudgetPolicy, …), scope-tagged
//! in memory — there is no compile step and no intermediate artifact. This is
//! still the payoff of one language, one schema (D20): what validates is
//! literally what runs.
//!
//! Consumers call `snapshot()` (mtime-fingerprint cache, so admin edits are
//! live). Invalid config fails closed: the gateway denies, dispatch pauses,
//! `server start` refuses to boot — and `roster server validate` prints every
//! error. `load()` is side-effect free.

use crate::action::ActionPolicy;
use crate::gateway::budget::BudgetPolicy;
use crate::gateway::schema::Policy;
use crate::mind::context::{CompiledContextPolicy, ContextPolicy};
use crate::mind::memory::{CompiledMemoryPolicy, MemoryPolicy};
use crate::mind::storage::{CompiledStoragePolicy, StoragePolicy};
use crate::paths;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

/// The published box image. Tracks `:latest` deliberately: the host re-pulls
/// on every server start, so a deployment stays current without a binary
/// upgrade. `[engine] image` in org.toml overrides (e.g. a local build).
///
/// The cost of that currency is coupling: the box carries pi and the box
/// extensions, so a release changing the `$HOME` map or a tool's shape must
/// publish the binary and the image together. `[engine] dir` resolves
/// extensions from a checkout instead, which is how a deployment tracking
/// this repo runs ahead of the published image.
pub const DEFAULT_BOX_IMAGE: &str = "ghcr.io/manasgarg/roster-box:latest";

/// A service connection (`connections/<name>.toml`): one intent — "this
/// worker may act on that service" — compiled into a grant with injection,
/// an env exposure, and a provider template, all keyed by one name that is
/// also the vault credential. Missing secret ⇒ disabled with a warning, not
/// a config failure (nothing forwards a sentinel either way).
#[derive(Clone, Debug)]
pub struct Connection {
    pub name: String,
    pub provider: String,
    /// Availability edges: `[grant.<worker>]` sections ("org" is the
    /// fleet-wide edge). Each edge carries its own scope in provider-declared
    /// dimensions (registry `scope_dims`; discord: servers/channels) — one
    /// scope per edge, every enforcement point: listeners refuse attachment
    /// outside it, the gateway compiles it into path predicates. An empty
    /// edge is unrestricted; an empty map is a connection granted to no one.
    /// Legacy `workers = [..]`/`scope = "org"` + `[restrict]` files parse
    /// into identical edges.
    pub grants: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<String>>>,
    pub hosts: Vec<String>,
    pub methods: Vec<String>,
    pub env: String,
    /// Secret present in the vault?
    pub enabled: bool,
}

impl Connection {
    /// The edge governing this worker, if any: the worker's own edge wins
    /// over the org-wide one.
    pub fn grant_for(
        &self,
        worker: &str,
    ) -> Option<&std::collections::BTreeMap<String, Vec<String>>> {
        self.grants.get(worker).or_else(|| self.grants.get("org"))
    }

    pub fn applies_to(&self, worker: &str) -> bool {
        self.grant_for(worker).is_some()
    }

    /// The surface restriction a listener must enforce for this worker. No
    /// edge = nothing admitted; an empty edge = unrestricted. Union
    /// semantics: every scope entry admits surfaces — a listed id is
    /// reachable even when its server isn't listed, a listed server admits
    /// all its channels, a listed class admits surfaces of that class. DMs
    /// are admitted by default; a scope that names classes is exhaustive,
    /// so `surfaces = ["public"]` means no DMs. An Unknown class never
    /// matches a class entry (fail closed) — only ids and servers admit it.
    pub fn allows_surface(
        &self,
        worker: &str,
        server_id: Option<&str>,
        channel_id: &str,
        class: SurfaceClass,
    ) -> bool {
        let Some(restrict) = self.grant_for(worker) else {
            return false;
        };
        let servers = restrict.get("servers");
        let surfaces = restrict.get("surfaces");
        let classes: Vec<&str> = surfaces
            .into_iter()
            .flatten()
            .map(String::as_str)
            .filter(|s| SurfaceClass::parse(s).is_some())
            .collect();
        if let Some(list) = surfaces {
            if list.iter().any(|c| c == channel_id) {
                return true;
            }
        }
        if class == SurfaceClass::Dm {
            // A DM is 1:1 and sought-out: admitted unless the scope names
            // classes and leaves "dm" out.
            return classes.is_empty() || classes.contains(&"dm");
        }
        if servers.is_none() && surfaces.is_none() {
            return true;
        }
        if let Some(word) = class.word() {
            if classes.contains(&word) {
                return true;
            }
        }
        if let (Some(list), Some(sid)) = (servers, server_id) {
            if list.iter().any(|s| s == sid) {
                return true;
            }
        }
        false
    }
}

/// What kind of surface a message arrived on — the listener's
/// classification, recorded in channel meta and consulted by scope
/// evaluation. `Unknown` is a surface the listener has never classified;
/// it never matches a class entry in a scope (fail closed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceClass {
    Public,
    Private,
    Dm,
    Unknown,
}

impl SurfaceClass {
    /// The scope vocabulary: a scope entry that is one of these words is a
    /// class, everything else is an id.
    pub fn parse(s: &str) -> Option<SurfaceClass> {
        match s {
            "public" => Some(SurfaceClass::Public),
            "private" => Some(SurfaceClass::Private),
            "dm" => Some(SurfaceClass::Dm),
            _ => None,
        }
    }

    pub fn word(&self) -> Option<&'static str> {
        match self {
            SurfaceClass::Public => Some("public"),
            SurfaceClass::Private => Some("private"),
            SurfaceClass::Dm => Some("dm"),
            SurfaceClass::Unknown => None,
        }
    }
}

/// A host resource connection (`kind = "host-dir"` / `"host-repo"` in
/// `connections/<name>.toml`): no secret, no gateway rules — granting one
/// materializes it in the box filesystem under `$HOME/mnt/<name>`
/// (docs/plans/worker-environment.md). The name doubles as the mount
/// directory, so it is restricted to path-safe characters.
#[derive(Clone, Debug)]
pub struct HostMount {
    pub name: String,
    pub kind: HostMountKind,
    pub path: PathBuf,
    /// None = org-wide; Some = these workers only.
    pub workers: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostMountKind {
    /// `kind = "host-dir"` — a plain directory, `mode = "ro"` (default) or
    /// `"rw"`. An rw grant on a dir roster doesn't back up warns at load:
    /// no gate, no snapshots — a bad run's writes there are unrecoverable.
    Dir { rw: bool },
    /// `kind = "host-repo"` — a git repository, `write = "ro"` (default) or
    /// `"gated"`: the run works on a branch and lands it through the
    /// validated `repo_push` action; the host stays sole writer of `branch`.
    /// A gated repo may declare its own write contract:
    /// `write_from = "clean-room"` (only runs that carried no interaction
    /// content get a writable clone) or `"any-run"` (participant scanning
    /// only). None = the org `[knowledge] write_from` default.
    Repo {
        gated: bool,
        branch: String,
        write_from: Option<String>,
    },
}

impl HostMount {
    pub fn applies_to(&self, worker: &str) -> bool {
        match &self.workers {
            None => true,
            Some(list) => list.iter().any(|w| w == worker),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Expose {
    /// "org" or "org/<worker>" — which workers see this env var.
    pub scope: String,
    /// Vault credential name (must exist — fail closed, like listeners).
    pub credential: String,
    /// The env var set in the box (to the sentinel, never the real value).
    pub env: String,
}

/// `[box]` in org.toml — the container's hardening and resource envelope, plus
/// warm-session wall-clock ceilings. All optional; the defaults below apply
/// when the section (or a key) is absent. A bad value falls back to the default
/// rather than failing the whole config (these are operational knobs, not
/// grants).
#[derive(Clone, Debug)]
pub struct BoxPolicy {
    /// `--pids-limit` (fork-bomb guard). <= 0 disables the flag.
    pub pids_limit: i64,
    /// `--memory` (e.g. "4g"). None = unlimited (a host-DoS risk; set it).
    pub memory: Option<String>,
    /// `--cpus` (e.g. "2"). None = unlimited.
    pub cpus: Option<String>,
    /// Install host firewall rules pinning the locked network's egress to the
    /// gateway host:port only (F3). Off by default: it needs root/CAP_NET_ADMIN,
    /// and when off the runner warns that host-local services stay reachable.
    pub egress_lockdown: bool,
    /// Hard wall-clock ceiling for a whole warm session (minutes).
    pub session_ceiling_min: f64,
    /// Hard wall-clock ceiling for a single warm-session turn (minutes) — the
    /// bound the idle timer can't provide, since a wedged turn never goes idle.
    pub turn_ceiling_min: f64,
}

impl Default for BoxPolicy {
    fn default() -> Self {
        Self {
            pids_limit: 1024,
            memory: None,
            cpus: None,
            egress_lockdown: false,
            session_ceiling_min: 60.0,
            turn_ceiling_min: 15.0,
        }
    }
}

/// `[fleet]` in org.toml — deployment-wide settings that have no narrower
/// home now that the channel owns everything else
/// (docs/plans/one-identity-one-room.md).
#[derive(Debug, Clone, Default)]
pub struct FleetPolicy {
    /// May a listener mint a channel for a room nobody configured?
    ///
    /// Off by default, and that default is load-bearing: a bot sees every
    /// room it has been invited to, including Discord *categories* that
    /// carry no conversation at all, and each channel is a whole mind with
    /// a store, a queue and a snapshot rotation. Opting in is cheap; opting
    /// out after fifty rooms have been minted is not.
    pub autoprovision: bool,
}

fn parse_fleet_policy(v: Option<&toml::Value>, errors: &mut Vec<String>) -> FleetPolicy {
    let d = FleetPolicy::default();
    let Some(v) = v else { return d };
    let autoprovision = match v.get("autoprovision") {
        None => d.autoprovision,
        Some(x) => match x.as_bool() {
            Some(b) => b,
            None => {
                errors.push("org.toml [fleet] autoprovision: must be true or false".into());
                d.autoprovision
            }
        },
    };
    FleetPolicy { autoprovision }
}

fn parse_box_policy(v: Option<&toml::Value>) -> BoxPolicy {
    let d = BoxPolicy::default();
    let Some(v) = v else { return d };
    let num = |key: &str| -> Option<f64> {
        v.get(key)
            .and_then(|x| x.as_float().or_else(|| x.as_integer().map(|i| i as f64)))
    };
    let string_like = |key: &str| -> Option<String> {
        v.get(key).and_then(|x| {
            x.as_str()
                .map(str::to_string)
                .or_else(|| x.as_integer().map(|i| i.to_string()))
                .or_else(|| x.as_float().map(|f| f.to_string()))
        })
    };
    BoxPolicy {
        pids_limit: v
            .get("pids_limit")
            .and_then(|x| x.as_integer())
            .unwrap_or(d.pids_limit),
        memory: string_like("memory"),
        cpus: string_like("cpus"),
        egress_lockdown: v
            .get("egress_lockdown")
            .and_then(|x| x.as_bool())
            .unwrap_or(d.egress_lockdown),
        session_ceiling_min: num("session_ceiling_min")
            .filter(|m| *m > 0.0)
            .unwrap_or(d.session_ceiling_min),
        turn_ceiling_min: num("turn_ceiling_min")
            .filter(|m| *m > 0.0)
            .unwrap_or(d.turn_ceiling_min),
    }
}

pub struct Loaded {
    pub policy: Policy,
    pub budget: BudgetPolicy,
    pub actions: ActionPolicy,
    pub context: CompiledContextPolicy,
    pub memory: CompiledMemoryPolicy,
    pub storage: CompiledStoragePolicy,
    /// (worker, platform, vault credential) — `server start` starts one
    /// listener each. Platforms: "discord", "slack".
    pub listeners: Vec<(String, String, String)>,
    /// `[[expose]]` — env vars set in the box to the sentinel; the gateway's
    /// per-grant injection swaps in the real credential in transit, only on
    /// requests the grant's scope allows. Leaking the box env leaks nothing.
    /// Includes the exposures compiled from enabled connections.
    pub exposes: Vec<Expose>,
    /// Service connections, for `connection ls` and the wizard.
    pub connections: Vec<Connection>,
    /// Host-dir / host-repo connections — materialized as box mounts at
    /// provision time, never as gateway rules.
    pub host_mounts: Vec<HostMount>,
    /// Non-fatal conditions (e.g. a disabled connection) — printed by
    /// `validate` and `server start`, never fail-closed.
    pub warnings: Vec<String>,
    pub workers: Vec<String>,
    /// `[engine] dir` in org.toml — a dev checkout mounted read-only over the
    /// engine baked into the box image. Unset (the default) runs the
    /// baked engine.
    pub engine_dir: Option<PathBuf>,
    /// The box image workers run in — `[engine] image` in org.toml, or the
    /// published image (always `:latest`; the host re-pulls at server start).
    /// Point it at a locally built tag to iterate on the Dockerfile.
    pub box_image: String,
    /// `[box]` — container hardening/resource envelope and session ceilings.
    pub box_policy: BoxPolicy,
    /// `[fleet]` — deployment-wide settings: autoprovisioning and where the
    /// one identity lives.
    pub fleet: FleetPolicy,
}

/// Parse and validate everything, collecting every error (not just the first).
/// Side-effect free — this is also `roster server validate`.
pub fn load() -> Result<Loaded, Vec<String>> {
    let mut errors: Vec<String> = Vec::new();
    let org_path = paths::org_file();
    let org = match read_toml(&org_path) {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("{}: {e}", org_path.display()));
            toml::Value::Table(Default::default())
        }
    };

    // A worker spec left on disk is a deployment that never migrated. Loading
    // past it boots with none of its grants, budgets, actions or trust — the
    // bot goes mute while the gateway denies everything, and it reads as a bug
    // rather than a migration. Say so instead (docs/plans/one-identity-one-room.md).
    for stray in stray_worker_specs() {
        errors.push(format!(
            "{}: the worker entity is gone — this deployment has one identity \
             (config/identity.md) and one spec per channel (config/channels/<slug>/channel.toml). \
             Move its grants, budgets, actions and trust into org.toml, its identity into \
             config/identity.md, then delete config/workers/",
            stray.display()
        ));
    }

    let mut rules: Vec<Value> = Vec::new();
    let mut limits: Vec<Value> = Vec::new();
    let mut actions: Vec<Value> = Vec::new();
    let mut trust: Vec<Value> = Vec::new();
    // Deployment-wide rules are collected apart and appended AFTER the
    // channels', because the judge and the trust ladder are first-match-wins:
    // a channel that cannot be reached before org cannot narrow anything.
    let mut org_rules: Vec<Value> = Vec::new();
    let mut org_actions: Vec<Value> = Vec::new();
    let mut org_trust: Vec<Value> = Vec::new();
    let mut listeners: Vec<(String, String, String)> = Vec::new();
    let mut exposes: Vec<Expose> = Vec::new();
    let mut workers: Vec<String> = Vec::new();

    let default_context = context_policy(org.get("context"), None).unwrap_or_else(|e| {
        errors.push(format!("org.toml [context]: {e}"));
        ContextPolicy::default()
    });
    let default_memory = memory_policy(org.get("memory"), None).unwrap_or_else(|e| {
        errors.push(format!("org.toml [memory]: {e}"));
        MemoryPolicy::default()
    });
    let default_storage = storage_policy(&org, None).unwrap_or_else(|e| {
        errors.push(format!("org.toml [knowledge]: {e}"));
        StoragePolicy::default()
    });
    let mut worker_context = std::collections::HashMap::new();
    let mut worker_memory = std::collections::HashMap::new();
    let mut worker_storage = std::collections::HashMap::new();

    warn_rule_shape(&org, "org.toml", &mut errors);
    for g in array(&org, "grant") {
        org_rules.push(with_scope(g, "org"));
    }
    for a in array(&org, "action") {
        org_actions.push(with_scope(a, "org"));
    }
    for t in array(&org, "trust") {
        org_trust.push(with_scope(t, "org"));
    }
    let org_budget = org.get("budget");
    for l in org_budget.map(|b| array(b, "limit")).unwrap_or_default() {
        limits.push(with_scope(l, "org"));
    }
    for e in array(&org, "expose") {
        parse_expose(e, "org", "org.toml", &mut exposes, &mut errors);
    }

    let engine_dir = org
        .get("engine")
        .and_then(|e| e.get("dir"))
        .and_then(|v| v.as_str())
        .map(PathBuf::from);

    let box_image = match org.get("engine").and_then(|e| e.get("image")) {
        None => DEFAULT_BOX_IMAGE.to_string(),
        Some(v) => match v.as_str().map(str::trim) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => {
                errors.push(
                    "org.toml [engine] image: must be a non-empty string — an image \
                     reference (registry or locally built tag)"
                        .into(),
                );
                DEFAULT_BOX_IMAGE.to_string()
            }
        },
    };

    let box_policy = parse_box_policy(org.get("box"));
    let fleet = parse_fleet_policy(org.get("fleet"), &mut errors);

    // Channels are the governed subjects. They are enumerated from the
    // registry — the rooms that actually exist — unioned with any the
    // operator wrote a spec for. A channel with no spec is the normal case
    // and runs on deployment policy; the spec exists only to *narrow* it.
    {
        let mut names: Vec<String> = crate::channel::links::registered();
        names.extend(
            std::fs::read_dir(paths::channels_config_dir())
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().into_owned()),
        );
        names.sort();
        names.dedup();
        for name in names {
            let spec = paths::channel_spec_file(&name);
            // "org" is the deployment: the root scope, the fleet-wide grant
            // edge. A channel by that name would collide with both.
            if name == "org" {
                errors.push(format!(
                    "{}: \"org\" is reserved (the org scope and the fleet-wide [grant.org] edge) — rename the channel",
                    spec.display()
                ));
                continue;
            }
            let w = match spec.exists() {
                false => toml::Value::Table(Default::default()),
                true => match read_toml(&spec) {
                    Ok(v) => v,
                    Err(e) => {
                        errors.push(format!("{}: {e}", spec.display()));
                        continue;
                    }
                },
            };
            if spec.exists() {
                let declared = w.get("slug").and_then(|v| v.as_str());
                if declared != Some(name.as_str()) {
                    errors.push(format!(
                        "{}: slug {declared:?} != folder \"{name}\"",
                        spec.display()
                    ));
                    continue;
                }
            }
            let scope = format!("org/{name}");
            workers.push(name.clone());
            match context_policy(w.get("context"), Some(&default_context)) {
                Ok(p) => {
                    worker_context.insert(name.clone(), p);
                }
                Err(e) => errors.push(format!("{name} [context]: {e}")),
            }
            match memory_policy(w.get("memory"), Some(&default_memory)) {
                Ok(p) => {
                    worker_memory.insert(name.clone(), p);
                }
                Err(e) => errors.push(format!("{name} [memory]: {e}")),
            }
            match storage_policy(&w, Some(&default_storage)) {
                Ok(storage) => {
                    match crate::mind::storage::validate_worker_overlay(&default_storage, &storage)
                    {
                        Ok(()) => {
                            worker_storage.insert(name.clone(), storage);
                        }
                        Err(e) => errors.push(format!("{name} [knowledge]: {e}")),
                    }
                }
                Err(e) => errors.push(format!("{name} [knowledge]: {e}")),
            }
            warn_rule_shape(&w, &name, &mut errors);
            // A channel spec is reached before org now, so first-match-wins
            // would let it widen as easily as narrow. These three checks are
            // what make "override to narrow" true rather than aspirational:
            // a channel may deny, may gate, and may lower trust — never the
            // reverse, and never conjure an action the deployment withheld.
            for g in array(&w, "grant") {
                let g = with_scope(g, &scope);
                match g.get("verdict").and_then(Value::as_str) {
                    Some("deny") => rules.push(g),
                    other => errors.push(format!(
                        "{name} [[grant]] {}: a channel may only narrow — verdict must be \"deny\", not {:?}. \
                         Access is granted deployment-wide in org.toml.",
                        g.get("name").and_then(Value::as_str).unwrap_or("?"),
                        other.unwrap_or("unset")
                    )),
                }
            }
            for a in array(&w, "action") {
                let a = with_scope(a, &scope);
                let action = a.get("name").and_then(Value::as_str).unwrap_or("");
                match org_actions
                    .iter()
                    .find(|o| o.get("name").and_then(Value::as_str) == Some(action))
                {
                    None => errors.push(format!(
                        "{name} [[action]] {action:?}: a channel may only narrow — this action is \
                         not granted in org.toml, and a channel cannot grant one"
                    )),
                    Some(o) if trust_rank(&a) > trust_rank(o) => errors.push(format!(
                        "{name} [[action]] {action:?}: trust {:?} is looser than the deployment's \
                         {:?} — a channel may only lower it",
                        a.get("trust").and_then(Value::as_str).unwrap_or("gate"),
                        o.get("trust").and_then(Value::as_str).unwrap_or("gate"),
                    )),
                    Some(_) => actions.push(a),
                }
            }
            for t in array(&w, "trust") {
                let t = with_scope(t, &scope);
                match t.get("level").and_then(Value::as_str) {
                    Some("gate") => trust.push(t),
                    other => errors.push(format!(
                        "{name} [[trust]] {:?}: a channel may only narrow — level must be \"gate\", \
                         not {:?}",
                        t.get("intent").and_then(Value::as_str).unwrap_or("?"),
                        other.unwrap_or("unset")
                    )),
                }
            }
            // [[trigger]] retired (docs/work.md): periodic
            // invocation is the heartbeat; other cadences are the worker's own
            // recurring templates in its task partition.
            if w.get("trigger").is_some() {
                errors.push(format!(
                    "{name}: [[trigger]] has retired — move cadences into this room's own recurring templates (talk to it, or roster channel task ls {name})"
                ));
            }
            // `heartbeat` is retired: the pulse is the dispatch loop's own
            // timer now, host-side with no box (docs/plans/one-identity-one-room.md).
            // A room that wants periodic work says so with a recurring template.
            if w.get("heartbeat").is_some() {
                errors.push(format!(
                    "{name}: `heartbeat` is retired — the host tick replaced it. \
                     For periodic work in this room, add a recurring template to \
                     its task partition instead."
                ));
            }
            if let Some(b) = w.get("budget") {
                for l in array(b, "limit") {
                    limits.push(with_scope(l, &scope));
                }
            }
            for e in array(&w, "expose") {
                parse_expose(e, &scope, &name, &mut exposes, &mut errors);
            }
            // [channels] — which vault credential each of this worker's
            // inbound edges uses. Two listeners on one credential would
            // double-file every message, so that is a validation error, not a
            // runtime surprise.
            if w.get("channels").is_some() {
                errors.push(format!(
                    "{name}: [channels] moved to the connection — declare the bot with \
                     a [listen] block on its connection file, not on a channel"
                ));
            }
        }
    }

    // Deployment-wide last: a channel's narrowing rule is only a narrowing if
    // the judge reaches it first.
    rules.extend(org_rules);
    actions.extend(org_actions);
    trust.extend(org_trust);
    // Budgets need no reordering: every applicable limit binds, so a channel
    // limit narrows by construction and can never widen.

    // Service connections (connections/<name>.toml). Their grants are spliced
    // BEFORE all hand-written grants: first-match-wins, and a connection is
    // host-specific by construction, so it must not be shadowed by a broad
    // hand-written rule like `web-fetch` (GET on *).
    let mut warnings: Vec<String> = Vec::new();
    let mut connections: Vec<Connection> = Vec::new();
    let mut host_mounts: Vec<HostMount> = Vec::new();
    let mut connection_rules: Vec<Value> = Vec::new();
    let registry = crate::credential::registry::registry_json();
    let mut connection_files: Vec<PathBuf> = std::fs::read_dir(paths::connections_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("toml"))
        .collect();
    connection_files.sort();
    for path in connection_files {
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let v = match read_toml(&path) {
            Ok(v) => v,
            Err(e) => {
                errors.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("service");
        match kind {
            "service" => {}
            "host-dir" | "host-repo" => {
                match compile_host_mount(&name, kind, &v, &workers) {
                    Ok((mount, mut warns)) => {
                        warnings.append(&mut warns);
                        host_mounts.push(mount);
                    }
                    Err(mut e) => errors.append(&mut e),
                }
                continue;
            }
            other => {
                errors.push(format!(
                    "connection \"{name}\": unknown kind \"{other}\" (service, host-dir, host-repo)"
                ));
                continue;
            }
        }
        match compile_connection(
            &name,
            &v,
            &workers,
            |p| registry.contains_key(p),
            |c| crate::credential::vault::get_credential(c).is_some(),
            |p| {
                registry.get(p).and_then(|entry| {
                    entry.get("model_hosts").and_then(Value::as_array).map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                })
            },
            |p| {
                registry
                    .get(p)
                    .and_then(|entry| entry.get("scope_dims").and_then(Value::as_array))
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default()
            },
            |p| {
                registry
                    .get(p)
                    .and_then(|entry| entry.get("surface_classes").and_then(Value::as_array))
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default()
            },
        ) {
            Ok((connection, rules, connection_exposes, warning)) => {
                connection_rules.extend(rules);
                exposes.extend(connection_exposes);
                warnings.extend(warning);
                // A bot is declared on its own connection now: one deployment,
                // one identity, so a listener needs no worker to belong to —
                // each inbound message resolves to the channel its surface
                // belongs to.
                if v.get("listen")
                    .is_some_and(|l| l.as_bool().unwrap_or(true) || l.as_table().is_some())
                {
                    let platform = connection.provider.clone();
                    match listeners.iter().find(|(_, p, _)| *p == platform) {
                        Some((_, _, taken)) => errors.push(format!(
                            "connections \"{taken}\" and \"{}\" both declare a {platform} \
                             listener — one deployment is one bot per platform",
                            connection.name
                        )),
                        None => listeners.push((
                            connection.name.clone(),
                            platform,
                            connection.name.clone(),
                        )),
                    }
                }
                connections.push(connection);
            }
            Err(mut e) => errors.append(&mut e),
        }
    }
    connection_rules.extend(rules);
    let rules = connection_rules;

    // Validate by deserializing into the runtime's own types.
    let policy = parse::<Policy>(&mut errors, "policy (grants)", json!({ "rules": rules }));
    let budget = parse::<BudgetPolicy>(
        &mut errors,
        "budget",
        json!({
            "scope": "org",
            "currencies": org_budget.and_then(|b| b.get("currencies")).map(to_json).unwrap_or(json!([])),
            "vars": org_budget.and_then(|b| b.get("vars")).map(to_json).unwrap_or(json!({})),
            "meters": org_budget.map(|b| array(b, "meter")).unwrap_or_default().iter().map(|m| to_json(m)).collect::<Vec<_>>(),
            "limits": limits,
        }),
    );
    let actions = parse::<ActionPolicy>(
        &mut errors,
        "actions/trust",
        json!({ "actions": actions, "trust": trust }),
    );

    validate_exposes(
        &exposes,
        |name| crate::credential::vault::get_credential(name).is_some(),
        &mut errors,
    );

    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(Loaded {
        policy,
        budget,
        actions,
        context: CompiledContextPolicy {
            default: default_context,
            workers: worker_context,
        },
        memory: CompiledMemoryPolicy {
            default: default_memory,
            workers: worker_memory,
        },
        storage: CompiledStoragePolicy {
            default: default_storage,
            workers: worker_storage,
        },
        listeners,
        exposes,
        connections,
        host_mounts,
        warnings,
        workers,
        engine_dir,
        box_image,
        box_policy,
        fleet,
    })
}

/// Compile one connection file into (record, judge rules, exposures, warning).
/// What one connection file compiles into: the record, the judge rules it
/// contributes, its env exposures, and a warning when it is disabled.
type CompiledConnection = (Connection, Vec<Value>, Vec<Expose>, Option<String>);

/// Pure over the injected lookups, so it is unit-testable.
#[allow(clippy::too_many_arguments)]
fn compile_connection(
    name: &str,
    v: &toml::Value,
    known_workers: &[String],
    provider_exists: impl Fn(&str) -> bool,
    secret_exists: impl Fn(&str) -> bool,
    model_hosts_of: impl Fn(&str) -> Option<Vec<String>>,
    scope_dims_of: impl Fn(&str) -> Vec<String>,
    surface_classes_of: impl Fn(&str) -> Vec<String>,
) -> Result<CompiledConnection, Vec<String>> {
    let mut errors = Vec::new();
    let ctx = format!("connection \"{name}\"");

    let provider = v
        .get("provider")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string();
    let inject_header = v
        .get("inject_header")
        .and_then(|x| x.as_str())
        .map(str::to_string);
    let inject_value = v
        .get("inject_value")
        .and_then(|x| x.as_str())
        .map(str::to_string);
    let inline_inject = match (&inject_header, &inject_value) {
        (Some(_), Some(_)) => true,
        (None, None) => false,
        _ => {
            errors.push(format!(
                "{ctx}: inject_header and inject_value must be provided together"
            ));
            false
        }
    };
    if provider.is_empty() {
        errors.push(format!("{ctx}: needs provider = \"<registry name>\""));
    } else if !provider_exists(&provider) && !inline_inject {
        errors.push(format!(
            "{ctx}: unknown provider \"{provider}\" (add inject_header + inject_value or declare it in providers.toml)"
        ));
    }

    let strings = |key: &str| -> Option<Vec<String>> {
        v.get(key).and_then(|x| x.as_array()).map(|a| {
            a.iter()
                .filter_map(|s| s.as_str())
                .map(str::to_string)
                .collect()
        })
    };
    let org_scoped = v.get("scope").and_then(|x| x.as_str()) == Some("org");
    // Accept the pre-rename key so upgraded deployments keep parsing.
    let workers = strings("workers").or_else(|| strings("imps"));
    let dims = scope_dims_of(&provider);
    let surface_classes = surface_classes_of(&provider);

    // Availability edges. New form: `[grant.<worker>]` tables, each with its
    // own provider-dim scope. Legacy form: `workers = [..]` / `scope = "org"`
    // with one shared `[restrict]` — parsed into identical edges. Neither
    // form present = connected but granted to no one (the resting state
    // between `connection add` and `connection grant`).
    let mut grants: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, Vec<String>>,
    > = Default::default();
    let has_legacy = workers.is_some() || org_scoped || v.get("restrict").is_some();
    if let Some(g) = v.get("grant") {
        if has_legacy {
            errors.push(format!(
                "{ctx}: choose [grant.<worker>] tables OR the legacy workers/scope/[restrict] keys, not both"
            ));
        }
        match g.as_table() {
            Some(table) => {
                for (who, edge) in table {
                    if who != "org" && !known_workers.contains(who) {
                        errors.push(format!("{ctx}: no such worker \"{who}\" in [grant.{who}]"));
                    }
                    match edge.as_table() {
                        Some(t) => {
                            let scope = parse_edge_scope(
                                t,
                                &format!("{ctx}: grant.{who}"),
                                &provider,
                                &dims,
                                &surface_classes,
                                &mut errors,
                            );
                            grants.insert(who.clone(), scope);
                        }
                        None => errors.push(format!(
                            "{ctx}: [grant.{who}] must be a table of <dimension> = [\"id\", ..]"
                        )),
                    }
                }
            }
            None => errors.push(format!(
                "{ctx}: [grant] must be a table of [grant.<worker>] sections"
            )),
        }
    } else {
        let shared = match v.get("restrict") {
            Some(r) => match r.as_table() {
                Some(table) => parse_edge_scope(
                    table,
                    &format!("{ctx}: restrict"),
                    &provider,
                    &dims,
                    &surface_classes,
                    &mut errors,
                ),
                None => {
                    errors.push(format!(
                        "{ctx}: [restrict] must be a table of <dimension> = [\"id\", ..]"
                    ));
                    Default::default()
                }
            },
            None => Default::default(),
        };
        match (&workers, org_scoped) {
            (Some(_), true) => errors.push(format!(
                "{ctx}: choose workers = [..] OR scope = \"org\", not both"
            )),
            (Some(list), false) => {
                for w in list {
                    if !known_workers.contains(w) {
                        errors.push(format!("{ctx}: no such worker \"{w}\""));
                    }
                }
                if list.is_empty() {
                    errors.push(format!(
                        "{ctx}: workers = [] grants nothing — use scope = \"org\" or name workers"
                    ));
                }
                for w in list {
                    grants.insert(w.clone(), shared.clone());
                }
            }
            (None, true) => {
                grants.insert("org".to_string(), shared);
            }
            (None, false) => {
                if v.get("restrict").is_some() {
                    errors.push(format!(
                        "{ctx}: [restrict] without an edge grants nothing — use [grant.<worker>] tables"
                    ));
                }
            }
        }
    }

    // A model provider's connection is a grant by default: hosts come from
    // the registry's model_hosts and there is no env exposure — the box
    // authenticates through sentinel logins and the gateway injects the real
    // credential in transit.
    let model_hosts = model_hosts_of(&provider);
    let is_model = model_hosts.is_some();
    let hosts = strings("hosts").or(model_hosts).unwrap_or_default();
    if hosts.is_empty() {
        errors.push(format!("{ctx}: needs hosts = [\"api.example.com\", ..]"));
    }
    // No methods key = no method limit ("*"): a connection grants the service,
    // not a verb subset. A methods = [..] line in the file narrows it.
    let methods = strings("methods").unwrap_or_else(|| vec!["*".into()]);
    let env = v
        .get("env")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string();
    if env.is_empty() && !is_model {
        errors.push(format!("{ctx}: needs env = \"<VAR the box sees>\""));
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    let enabled = secret_exists(name);
    let connection = Connection {
        name: name.to_string(),
        provider: provider.clone(),
        grants: grants.clone(),
        hosts: hosts.clone(),
        methods: methods.clone(),
        env: env.clone(),
        enabled,
    };
    if !enabled {
        // Disabled, not broken: no grant, no exposure, nothing to inject —
        // and the rest of the config keeps working.
        let fix = if name == connection.provider {
            format!("roster connection add {name}")
        } else {
            format!(
                "roster connection add {} --name {name}",
                connection.provider
            )
        };
        let warning =
            format!("{ctx} is disabled — no \"{name}\" credential in the vault (run: {fix})");
        return Ok((connection, Vec::new(), Vec::new(), Some(warning)));
    }

    let scope_of = |who: &str| {
        if who == "org" {
            "org".to_string()
        } else {
            format!("org/{who}")
        }
    };
    let mut rules: Vec<Value> = Vec::new();
    for (who, restrict) in &grants {
        let scope = scope_of(who);
        let mut inject = json!({ "credential": name, "provider": provider });
        if let (Some(header), Some(value)) = (&inject_header, &inject_value) {
            inject["headers"] = json!([{ "header": header, "value": value }]);
        }
        // A restricted discord connection compiles its scope into path
        // predicates, first-match-wins: allow the scoped surfaces, deny the
        // rest of that resource family, then the broad host allow for
        // everything else the API needs (users/@me, the gateway URL, …).
        //
        // Known limit, by design: a servers-only restriction can't be fully
        // enforced on `/channels/<id>` paths — Discord channel endpoints
        // don't carry the guild id — so there the listener's attachment rule
        // is the enforcement and the gateway stays broad. A channels
        // restriction IS fully enforced here.
        if provider == "discord" && !restrict.is_empty() {
            // Class entries (public/private/dm) can't compile to static path
            // predicates — a URL doesn't reveal a channel's class — so they
            // compile to a channelClassIn rule the judge evaluates against
            // the listener's recorded classification, failing closed on
            // channels the listener never classified.
            let surface_ids: Vec<&String> = restrict
                .get("surfaces")
                .into_iter()
                .flatten()
                .filter(|s| SurfaceClass::parse(s).is_none())
                .collect();
            let classes: Vec<&String> = restrict
                .get("surfaces")
                .into_iter()
                .flatten()
                .filter(|s| SurfaceClass::parse(s).is_some())
                .collect();
            for id in &surface_ids {
                rules.push(json!({
                    "scope": scope,
                    "name": format!("connection:{name}:channel:{id}"),
                    "match": { "host": hosts, "port": 443, "method": methods,
                               "pathPrefix": format!("/api/v10/channels/{id}") },
                    "verdict": "allow",
                    "inject": inject,
                }));
            }
            for id in restrict.get("servers").into_iter().flatten() {
                rules.push(json!({
                    "scope": scope,
                    "name": format!("connection:{name}:server:{id}"),
                    "match": { "host": hosts, "port": 443, "method": methods,
                               "pathPrefix": format!("/api/v10/guilds/{id}") },
                    "verdict": "allow",
                    "inject": inject,
                }));
            }
            // A surfaces restriction without a servers dim narrows the
            // /channels family: named classes admit their surfaces — or,
            // when only ids are named, DMs stay admitted by default (the
            // same rule the listener applies) — and everything else is
            // denied. With a servers dim the gateway must stay broad here:
            // channel endpoints don't carry the guild id (known limit).
            if restrict.contains_key("surfaces") && !restrict.contains_key("servers") {
                let admitted: Vec<&str> = if classes.is_empty() {
                    vec!["dm"]
                } else {
                    classes.iter().map(|s| s.as_str()).collect()
                };
                rules.push(json!({
                    "scope": scope,
                    "name": format!("connection:{name}:surface-classes"),
                    "match": { "host": hosts, "port": 443, "method": methods,
                               "pathPrefix": "/api/v10/channels",
                               "channelClassIn": admitted },
                    "verdict": "allow",
                    "inject": inject,
                }));
                rules.push(json!({
                    "scope": scope,
                    "name": format!("connection:{name}:deny-unscoped-channels"),
                    "match": { "host": hosts, "port": 443,
                               "pathPrefix": "/api/v10/channels" },
                    "verdict": "deny",
                }));
            }
            rules.push(json!({
                "scope": scope,
                "name": format!("connection:{name}:deny-unscoped-servers"),
                "match": { "host": hosts, "port": 443,
                           "pathPrefix": "/api/v10/guilds" },
                "verdict": "deny",
            }));
        }
        rules.push(json!({
            "scope": scope,
            "name": format!("connection:{name}"),
            "match": { "host": hosts, "port": 443, "method": methods },
            "verdict": "allow",
            "inject": inject,
        }));
    }
    let exposes = if env.is_empty() {
        Vec::new()
    } else {
        grants
            .keys()
            .map(|who| Expose {
                scope: scope_of(who),
                credential: name.to_string(),
                env: env.clone(),
            })
            .collect()
    };
    Ok((connection, rules, exposes, None))
}

/// One edge's scope: a table of <dimension> = ["id", ..], validated against
/// the provider's registry-declared dimensions. Unknown dimension = config
/// error, not a silently ignored key: a restriction the operator believes
/// exists MUST exist.
fn parse_edge_scope(
    table: &toml::value::Table,
    ctx: &str,
    provider: &str,
    dims: &[String],
    surface_classes: &[String],
    errors: &mut Vec<String>,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut out = std::collections::BTreeMap::new();
    for (dim, val) in table {
        // "channels" is the pre-rename name of the surfaces dim; normalize
        // so compiled scopes speak one vocabulary.
        let dim = if dim == "channels" && dims.iter().any(|d| d == "surfaces") {
            "surfaces".to_string()
        } else {
            dim.clone()
        };
        if !dims.contains(&dim) {
            let declared = if dims.is_empty() {
                "it declares none".to_string()
            } else {
                format!("it declares: {}", dims.join(", "))
            };
            errors.push(format!(
                "{ctx}: provider \"{provider}\" has no scope dimension \"{dim}\" ({declared})"
            ));
            continue;
        }
        let ids: Vec<String> = val
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if ids.is_empty() {
            errors.push(format!("{ctx}.{dim} needs a non-empty list of id strings"));
            continue;
        }
        // Class words are legal only in the surfaces dim, and only when the
        // provider declares it classifies them.
        for entry in &ids {
            if crate::config::SurfaceClass::parse(entry).is_some() {
                if dim != "surfaces" {
                    errors.push(format!(
                        "{ctx}.{dim}: \"{entry}\" is a surface class — it belongs in surfaces = [..]"
                    ));
                } else if !surface_classes.iter().any(|c| c == entry) {
                    errors.push(format!(
                        "{ctx}.{dim}: provider \"{provider}\" does not classify \"{entry}\" surfaces"
                    ));
                }
            }
        }
        out.insert(dim, ids);
    }
    out
}

/// Compile a `kind = "host-dir"` / `"host-repo"` connection file. No secret,
/// no rules — validation is about the path and the grant. Fail closed on a
/// missing path: a mount that silently doesn't appear is worse than a boot
/// refusal, because the worker was promised the resource.
fn compile_host_mount(
    name: &str,
    kind: &str,
    v: &toml::Value,
    known_workers: &[String],
) -> Result<(HostMount, Vec<String>), Vec<String>> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let ctx = format!("connection \"{name}\"");

    // The name becomes the container path `mnt/<name>` — path-safe only.
    let name_ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if !name_ok {
        errors.push(format!(
            "{ctx}: host mount names must be lowercase [a-z0-9-_] (the name is the mount directory)"
        ));
    }

    let path = v
        .get("path")
        .and_then(|x| x.as_str())
        .map(PathBuf::from)
        .unwrap_or_default();
    if !path.is_absolute() {
        errors.push(format!("{ctx}: needs an absolute path = \"/…\""));
    } else if !path.is_dir() {
        errors.push(format!("{ctx}: path {} is not a directory", path.display()));
    }

    let strings = |key: &str| -> Option<Vec<String>> {
        v.get(key).and_then(|x| x.as_array()).map(|a| {
            a.iter()
                .filter_map(|s| s.as_str())
                .map(str::to_string)
                .collect()
        })
    };
    let org_scoped = v.get("scope").and_then(|x| x.as_str()) == Some("org");
    let mut workers = strings("workers");
    // `[grant.<worker>]` edges name the mount's audience in the same shape
    // service connections use. Mounts declare no scope dimensions, so an edge
    // here must be empty.
    if let Some(g) = v.get("grant") {
        if workers.is_some() || org_scoped {
            errors.push(format!(
                "{ctx}: choose [grant.<worker>] tables OR the legacy workers/scope keys, not both"
            ));
        }
        match g.as_table() {
            Some(table) => {
                let mut list: Vec<String> = Vec::new();
                let mut org_edge = false;
                for (who, edge) in table {
                    if !edge.as_table().is_some_and(|t| t.is_empty()) {
                        errors.push(format!(
                            "{ctx}: [grant.{who}] must be empty — mounts declare no scope dimensions"
                        ));
                    }
                    if who == "org" {
                        org_edge = true;
                    } else {
                        list.push(who.clone());
                    }
                }
                if org_edge {
                    if !list.is_empty() {
                        errors.push(format!(
                            "{ctx}: [grant.org] already covers every worker — drop the named edges"
                        ));
                    }
                    workers = None;
                } else {
                    workers = Some(list);
                }
            }
            None => errors.push(format!(
                "{ctx}: [grant] must be a table of [grant.<worker>] sections"
            )),
        }
        // An empty [grant] is legal: the mount exists, granted to no one.
    } else {
        match (&workers, org_scoped) {
            (Some(_), true) => errors.push(format!(
                "{ctx}: choose workers = [..] OR scope = \"org\", not both"
            )),
            (None, false) => errors.push(format!(
                "{ctx}: needs workers = [\"<name>\", ..] or a [grant.<worker>] edge"
            )),
            (Some(list), false) => {
                if list.is_empty() {
                    errors.push(format!(
                        "{ctx}: workers = [] grants nothing — use scope = \"org\" or name workers"
                    ));
                }
            }
            (None, true) => {}
        }
    }
    if let Some(list) = &workers {
        for w in list {
            if !known_workers.contains(w) {
                errors.push(format!("{ctx}: no such worker \"{w}\""));
            }
        }
    }

    let mount_kind = match kind {
        "host-dir" => {
            let mode = v.get("mode").and_then(|x| x.as_str()).unwrap_or("ro");
            match mode {
                "ro" => HostMountKind::Dir { rw: false },
                "rw" => {
                    warnings.push(format!(
                        "{ctx}: rw grant on a dir roster does not back up — no gate, no \
                         snapshots; a bad run's writes there are unrecoverable by roster"
                    ));
                    HostMountKind::Dir { rw: true }
                }
                other => {
                    errors.push(format!(
                        "{ctx}: mode must be \"ro\" or \"rw\", not \"{other}\""
                    ));
                    HostMountKind::Dir { rw: false }
                }
            }
        }
        "host-repo" => {
            let write = v.get("write").and_then(|x| x.as_str()).unwrap_or("ro");
            let gated = match write {
                "ro" => false,
                "gated" => true,
                other => {
                    errors.push(format!(
                        "{ctx}: write must be \"ro\" or \"gated\", not \"{other}\""
                    ));
                    false
                }
            };
            // Bare repo (HEAD at the root) or a checkout (.git inside).
            if path.is_dir() && !path.join("HEAD").is_file() && !path.join(".git").exists() {
                errors.push(format!(
                    "{ctx}: path {} is not a git repository",
                    path.display()
                ));
            }
            // A gated repo's main is advanced by update-ref; on a checkout
            // that desyncs the worktree the operator is looking at. Bare only.
            if gated && path.is_dir() && !path.join("HEAD").is_file() {
                errors.push(format!(
                    "{ctx}: write = \"gated\" needs a bare repository (got a checkout — \
                     make one: git clone --bare)"
                ));
            }
            let branch = v
                .get("branch")
                .and_then(|x| x.as_str())
                .unwrap_or("main")
                .to_string();
            // The clean-room contract is per connection: this repo's own
            // word beats the org [knowledge] default. Meaningless on an ro
            // repo — reject rather than let dead config imply protection.
            let write_from = match v.get("write_from").and_then(|x| x.as_str()) {
                None => None,
                Some(_) if !gated => {
                    errors.push(format!(
                        "{ctx}: write_from applies to gated repos only (write = \"gated\")"
                    ));
                    None
                }
                Some(w @ ("clean-room" | "any-run")) => Some(w.to_string()),
                Some(other) => {
                    errors.push(format!(
                        "{ctx}: write_from must be \"clean-room\" or \"any-run\", not \"{other}\""
                    ));
                    None
                }
            };
            HostMountKind::Repo {
                gated,
                branch,
                write_from,
            }
        }
        _ => unreachable!("caller routes only host kinds here"),
    };

    if !errors.is_empty() {
        return Err(errors);
    }
    Ok((
        HostMount {
            name: name.to_string(),
            kind: mount_kind,
            path,
            workers,
        },
        warnings,
    ))
}

/// The env vars provisioning owns — an `[[expose]]` may not overwrite the
/// box's wiring (proxy, trust, identity), only add credential placeholders.
const RESERVED_ENV: &[&str] = &[
    "HOME",
    "TMPDIR",
    "PI_CODING_AGENT_DIR",
    "ANTHROPIC_API_KEY",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "NODE_USE_ENV_PROXY",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "CURL_CA_BUNDLE",
    "REQUESTS_CA_BUNDLE",
    "GIT_SSL_CAINFO",
    "PIP_CERT",
];

fn parse_expose(
    v: &toml::Value,
    scope: &str,
    source: &str,
    exposes: &mut Vec<Expose>,
    errors: &mut Vec<String>,
) {
    let field = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    match (field("credential"), field("env")) {
        (Some(credential), Some(env)) => exposes.push(Expose {
            scope: scope.to_string(),
            credential,
            env,
        }),
        _ => errors.push(format!(
            "{source} [[expose]]: needs string fields \"credential\" and \"env\""
        )),
    }
}

/// Every exposure must name a real credential (fail closed, like listener
/// credentials), a well-formed env name outside the reserved wiring, and no
/// two exposures that could reach the same worker may claim one env name.
fn validate_exposes(
    exposes: &[Expose],
    credential_exists: impl Fn(&str) -> bool,
    errors: &mut Vec<String>,
) {
    for (i, e) in exposes.iter().enumerate() {
        let well_formed = !e.env.is_empty()
            && !e.env.as_bytes()[0].is_ascii_digit()
            && e.env
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        if !well_formed {
            errors.push(format!(
                "[[expose]] env \"{}\": use UPPER_SNAKE_CASE",
                e.env
            ));
        }
        if RESERVED_ENV.contains(&e.env.as_str()) || e.env.starts_with("ROSTER_") {
            errors.push(format!(
                "[[expose]] env \"{}\" is reserved box wiring",
                e.env
            ));
        }
        if !credential_exists(&e.credential) {
            errors.push(format!(
                "[[expose]] {}: no \"{}\" credential in the vault — run: roster connection add <provider>",
                e.env, e.credential
            ));
        }
        for other in &exposes[i + 1..] {
            let overlap = e.scope == other.scope || e.scope == "org" || other.scope == "org";
            if e.env == other.env && overlap {
                errors.push(format!(
                    "[[expose]] env \"{}\" claimed twice for overlapping scopes {} and {}",
                    e.env, e.scope, other.scope
                ));
            }
        }
    }
}

/// The cached view. Reloads when any config file's fingerprint changes, so
/// admin edits are live without a restart. On invalid config returns Err —
/// callers fail closed.
pub fn snapshot() -> Result<Arc<Loaded>, String> {
    /// The cached config, keyed by the fingerprint it was loaded from.
    type Cached = Mutex<Option<(String, Arc<Loaded>)>>;
    static CACHE: OnceLock<Cached> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let fp = fingerprint();
    {
        let cached = cache.lock().unwrap();
        if let Some((cached_fp, loaded)) = cached.as_ref() {
            if *cached_fp == fp {
                return Ok(loaded.clone());
            }
        }
    }
    match load() {
        Ok(loaded) => {
            let loaded = Arc::new(loaded);
            *cache.lock().unwrap() = Some((fp, loaded.clone()));
            Ok(loaded)
        }
        Err(errors) => Err(errors.join("\n")),
    }
}

/// mtime+len of every config file, so an edit anywhere invalidates the cache.
/// How loose a trust level is: a channel may move an action down this ladder,
/// never up. Unset means the action grant's own default, T0.
fn trust_rank(v: &Value) -> u8 {
    match v.get("trust").and_then(Value::as_str).unwrap_or("gate") {
        "auto" => 2,
        "earned" => 1,
        _ => 0,
    }
}

/// Worker specs still on disk, if any. Empty directories don't count — the
/// box's `self/config` mount used to conjure those, and a leftover mountpoint
/// is not an unmigrated deployment.
fn stray_worker_specs() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(paths::workers_dir())
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|e| {
            let dir = e.path();
            ["worker.toml", "identity.md", "charter.md"]
                .into_iter()
                .map(move |f| dir.join(f))
        })
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found
}

fn fingerprint() -> String {
    fn stamp(path: &std::path::Path) -> String {
        std::fs::metadata(path)
            .map(|m| {
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                format!("{}:{mtime}:{}", path.display(), m.len())
            })
            .unwrap_or_else(|_| format!("{}:absent", path.display()))
    }
    // providers.toml feeds registry_json(), which load() validates connections
    // against — so an edit here must invalidate the cache too, or the daemon
    // serves a policy that `validate` already rejects.
    // The registry decides which channels exist at all, so a newly adopted
    // room must invalidate the cache the same way a spec edit does — load()
    // enumerates registry ∪ config/channels/.
    let mut parts = vec![
        stamp(&paths::org_file()),
        stamp(&paths::providers_file()),
        stamp(&paths::channel_links_file()),
        stamp(&paths::channels_config_dir()),
    ];
    let mut names: Vec<PathBuf> = std::fs::read_dir(paths::channels_config_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("channel.toml"))
        .collect();
    names.sort();
    for spec in names {
        parts.push(stamp(&spec));
    }
    let mut connections: Vec<PathBuf> = std::fs::read_dir(paths::connections_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    connections.sort();
    for c in connections {
        parts.push(stamp(&c));
    }
    // A connection's enabled-ness lives in the vault: the DIR mtime moves on
    // credential create/delete (not on token refresh rewrites, which must not
    // thrash this cache).
    parts.push(stamp(&crate::paths::vault_dir()));
    parts.join("|")
}

// ── helpers (moved from the retired deploy step) ─────────────────────────────

fn parse<T: serde::de::DeserializeOwned + Default>(
    errors: &mut Vec<String>,
    what: &str,
    v: Value,
) -> T {
    match serde_json::from_value::<T>(v) {
        Ok(t) => t,
        Err(e) => {
            errors.push(format!("{what}: {e}"));
            T::default()
        }
    }
}

type BErr = Box<dyn std::error::Error>;

fn context_policy(
    value: Option<&toml::Value>,
    base: Option<&ContextPolicy>,
) -> Result<ContextPolicy, BErr> {
    let mut merged = serde_json::to_value(base.cloned().unwrap_or_default())?;
    if let Some(value) = value {
        merge_json(&mut merged, to_json(value));
    }
    serde_json::from_value(merged).map_err(|e| format!("context policy is invalid: {e}").into())
}

fn memory_policy(
    value: Option<&toml::Value>,
    base: Option<&MemoryPolicy>,
) -> Result<MemoryPolicy, BErr> {
    let mut merged = serde_json::to_value(base.cloned().unwrap_or_default())?;
    if let Some(value) = value {
        merge_json(&mut merged, to_json(value));
    }
    serde_json::from_value(merged).map_err(|e| format!("memory policy is invalid: {e}").into())
}

fn storage_policy(
    value: &toml::Value,
    base: Option<&StoragePolicy>,
) -> Result<StoragePolicy, BErr> {
    let mut merged = serde_json::to_value(base.cloned().unwrap_or_default())?;
    let overlay = json!({
        "knowledge": value.get("knowledge").map(to_json).unwrap_or(json!({})),
        "store": value.get("store").map(to_json).unwrap_or(json!({})),
    });
    merge_json(&mut merged, overlay);
    let policy: StoragePolicy = serde_json::from_value(merged)
        .map_err(|error| format!("storage policy is invalid: {error}"))?;
    crate::mind::storage::validate(&policy)
        .map_err(|error| format!("storage policy is invalid: {error}"))?;
    Ok(policy)
}

fn merge_json(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Object(base), Value::Object(overlay)) => {
            for (key, value) in overlay {
                match base.get_mut(&key) {
                    Some(existing) => merge_json(existing, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, overlay) => *base = overlay,
    }
}

/// Validate a *candidate* `channels/<slug>/channel.toml` before it is written
/// (docs/plans/persistence-architecture.md: nothing invalid ever lands).
/// Covers every check that depends only on this document plus org.toml —
/// parse, declared slug, the policy blocks, the narrowing rules, retired
/// keys, expose shapes. Checks that span other files stay with the
/// whole-config pass, which the caller keeps as a backstop.
pub fn validate_channel_spec(slug: &str, text: &str) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    let w: toml::Value = match toml::from_str(text) {
        Ok(v) => v,
        Err(e) => return vec![format!("{slug}/channel.toml does not parse: {e}")],
    };
    let declared = w.get("slug").and_then(|v| v.as_str());
    if declared != Some(slug) {
        errors.push(format!(
            "slug {declared:?} must match the channel folder \"{slug}\""
        ));
    }
    // The org file supplies the defaults each worker block overlays.
    let org =
        read_toml(&paths::org_file()).unwrap_or_else(|_| toml::Value::Table(Default::default()));
    let default_context = context_policy(org.get("context"), None).unwrap_or_default();
    let default_memory = memory_policy(org.get("memory"), None).unwrap_or_default();
    let default_storage = storage_policy(&org, None).unwrap_or_default();
    if let Err(e) = context_policy(w.get("context"), Some(&default_context)) {
        errors.push(format!("[context]: {e}"));
    }
    if let Err(e) = memory_policy(w.get("memory"), Some(&default_memory)) {
        errors.push(format!("[memory]: {e}"));
    }
    match storage_policy(&w, Some(&default_storage)) {
        Ok(storage) => {
            if let Err(e) =
                crate::mind::storage::validate_worker_overlay(&default_storage, &storage)
            {
                errors.push(format!("[knowledge]: {e}"));
            }
        }
        Err(e) => errors.push(format!("[knowledge]: {e}")),
    }
    warn_rule_shape(&w, slug, &mut errors);
    // The narrowing rules, checked here so an invalid spec never lands rather
    // than being caught by the whole-config backstop after the write.
    let org_actions: Vec<Value> = array(&org, "action")
        .iter()
        .map(|a| with_scope(a, "org"))
        .collect();
    for g in array(&w, "grant") {
        if with_scope(g, slug).get("verdict").and_then(Value::as_str) != Some("deny") {
            errors.push(
                "[[grant]]: a channel may only narrow — verdict must be \"deny\". Access is \
                 granted deployment-wide in org.toml."
                    .into(),
            );
        }
    }
    for a in array(&w, "action") {
        let a = with_scope(a, slug);
        let action = a.get("name").and_then(Value::as_str).unwrap_or("");
        match org_actions
            .iter()
            .find(|o| o.get("name").and_then(Value::as_str) == Some(action))
        {
            None => errors.push(format!(
                "[[action]] {action:?}: not granted in org.toml — a channel may narrow an \
                 action, never grant one"
            )),
            Some(o) if trust_rank(&a) > trust_rank(o) => errors.push(format!(
                "[[action]] {action:?}: trust is looser than the deployment's — a channel may \
                 only lower it"
            )),
            Some(_) => {}
        }
    }
    for t in array(&w, "trust") {
        if with_scope(t, slug).get("level").and_then(Value::as_str) != Some("gate") {
            errors.push("[[trust]]: a channel may only narrow — level must be \"gate\"".into());
        }
    }
    for (key, gone) in [
        (
            "trigger",
            "[[trigger]] has retired — use a recurring template in this room's schedule",
        ),
        (
            "heartbeat",
            "`heartbeat` has retired — the host tick replaced it; use a recurring template",
        ),
        (
            "channels",
            "[channels] moved to the connection — declare the bot with a [listen] block",
        ),
        (
            "name",
            "`name` is not a channel key — the folder names the channel, and `slug` declares it",
        ),
    ] {
        if w.get(key).is_some() {
            errors.push(gone.into());
        }
    }
    let mut exposes = Vec::new();
    for e in array(&w, "expose") {
        parse_expose(e, &format!("org/{slug}"), slug, &mut exposes, &mut errors);
    }
    errors
}

fn read_toml(path: &std::path::Path) -> Result<toml::Value, BErr> {
    if !path.exists() {
        return Ok(toml::Value::Table(Default::default()));
    }
    Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
}

/// The array of tables under `key` in a TOML table (`[[key]]`), or empty.
fn array<'a>(v: &'a toml::Value, key: &str) -> Vec<&'a toml::Value> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default()
}

/// Flag the common `[grant]` (single table) written where `[[grant]]` (array of
/// tables) was meant: array() silently ignores the former, so the rule just
/// never exists and `validate` would otherwise call the config good.
fn warn_rule_shape(v: &toml::Value, ctx: &str, errors: &mut Vec<String>) {
    for key in ["grant", "action", "trust", "expose"] {
        if v.get(key).map(|x| !x.is_array()).unwrap_or(false) {
            errors.push(format!(
                "{ctx}: [{key}] must be a table array — write [[{key}]] (double brackets), not [{key}]"
            ));
        }
    }
}

fn to_json(v: &toml::Value) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn with_scope(v: &toml::Value, scope: &str) -> Value {
    let mut j = to_json(v);
    if let Some(obj) = j.as_object_mut() {
        obj.insert("scope".to_string(), json!(scope));
    }
    j
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expose(scope: &str, credential: &str, env: &str) -> Expose {
        Expose {
            scope: scope.into(),
            credential: credential.into(),
            env: env.into(),
        }
    }

    fn toml(s: &str) -> toml::Value {
        toml::from_str(s).unwrap()
    }

    /// "Deployment-wide, narrowed per channel" is a claim about ORDER: the
    /// judge and the trust ladder are first-match-wins, so a channel rule the
    /// judge reaches second can never narrow anything. Flipping the order
    /// makes the opposite risk real — a channel rule that *widens* would now
    /// win — so both halves belong in one test.
    #[test]
    fn a_channel_narrows_the_deployment_and_cannot_widen_it() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());
        std::fs::create_dir_all(paths::config_root()).unwrap();
        std::fs::write(
            paths::org_file(),
            "[[grant]]\nname = \"web\"\nverdict = \"allow\"\n[grant.match]\nhost = \"*\"\n\n\
             [[action]]\nname = \"message-user\"\nexecutor = \"message-user\"\ntrust = \"auto\"\n",
        )
        .unwrap();
        let spec = paths::channel_spec_file("quiet");
        std::fs::create_dir_all(spec.parent().unwrap()).unwrap();
        std::fs::write(
            &spec,
            "slug = \"quiet\"\n[[grant]]\nname = \"no-web\"\nverdict = \"deny\"\n\
             [grant.match]\nhost = \"*\"\n",
        )
        .unwrap();

        let loaded = load().expect("a narrowing spec must load");
        let names: Vec<&str> = loaded
            .policy
            .rules
            .iter()
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["no-web", "web"],
            "the channel's rule must be reached before the deployment's"
        );

        for (spec_text, hint) in [
            (
                "slug = \"quiet\"\n[[grant]]\nname = \"more\"\nverdict = \"allow\"\n",
                "only narrow",
            ),
            (
                "slug = \"quiet\"\n[[action]]\nname = \"repo-push\"\nexecutor = \"repo-push\"\n",
                "cannot grant one",
            ),
            (
                "slug = \"quiet\"\n[[action]]\nname = \"message-user\"\nexecutor = \"message-user\"\ntrust = \"auto\"\n[[trust]]\nintent = \"message-user\"\nlevel = \"auto\"\n",
                "only narrow",
            ),
        ] {
            std::fs::write(&spec, spec_text).unwrap();
            let err = load().err().expect("must be refused").join("\n");
            assert!(err.contains(hint), "{spec_text}\ngot: {err}");
        }
    }

    /// An unmigrated deployment must say so. Loading past a worker spec boots
    /// with none of its grants — the bot goes mute while the gateway denies
    /// everything, which reads as a bug rather than a migration.
    #[test]
    fn a_leftover_worker_spec_is_fatal_but_an_empty_mountpoint_is_not() {
        let _guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());
        std::fs::create_dir_all(paths::config_root()).unwrap();
        std::fs::write(paths::org_file(), "").unwrap();

        // What the box's old self/config mount left behind: an empty dir.
        std::fs::create_dir_all(paths::worker_dir("dobby")).unwrap();
        assert!(load().is_ok(), "an empty mountpoint is not a migration");

        std::fs::write(
            paths::worker_dir("dobby").join("worker.toml"),
            "name = \"dobby\"\n",
        )
        .unwrap();
        let err = load().err().expect("must be refused").join("\n");
        assert!(err.contains("the worker entity is gone"), "{err}");
    }

    #[test]
    fn connection_compiles_per_worker_grants_and_exposes() {
        let v = toml(
            r#"
            provider = "github"
            workers = ["dobby", "kdemo"]
            hosts = ["api.github.com"]
            env = "GH_TOKEN"
        "#,
        );
        let workers = vec!["dobby".to_string(), "kdemo".to_string()];
        let (c, rules, exposes, warning) = compile_connection(
            "github",
            &v,
            &workers,
            |_| true,
            |_| true,
            |_| None,
            |_| Vec::new(),
            |_| Vec::new(),
        )
        .unwrap();
        assert!(c.enabled);
        assert_eq!(c.methods, vec!["*"]); // the default: full access
        assert_eq!(rules.len(), 2);
        // Edges compile in name order (dobby, kdemo) — one rule per worker.
        assert_eq!(rules[0]["scope"], "org/dobby");
        assert_eq!(rules[1]["scope"], "org/kdemo");
        assert_eq!(rules[0]["name"], "connection:github");
        assert_eq!(rules[0]["match"]["host"][0], "api.github.com");
        assert_eq!(rules[0]["inject"]["credential"], "github");
        assert_eq!(exposes.len(), 2);
        assert_eq!(exposes[0].scope, "org/dobby");
        assert_eq!(exposes[0].env, "GH_TOKEN");
        assert!(warning.is_none());
    }

    #[test]
    fn generic_connection_carries_its_inline_injection_template() {
        let v = toml(
            r#"
            provider = "acme"
            scope = "org"
            hosts = ["api.acme.test"]
            methods = ["GET", "POST"]
            env = "ACME_TOKEN"
            inject_header = "authorization"
            inject_value = "Bearer {key}"
        "#,
        );
        let (_, rules, _, _) = compile_connection(
            "acme",
            &v,
            &[],
            |_| false,
            |_| true,
            |_| None,
            |_| Vec::new(),
            |_| Vec::new(),
        )
        .unwrap();
        assert_eq!(rules[0]["inject"]["provider"], "acme");
        assert_eq!(rules[0]["inject"]["headers"][0]["value"], "Bearer {key}");
    }

    #[test]
    fn model_connection_is_a_grant_by_default() {
        // Two lines of toml — hosts, methods, and the no-exposure shape all
        // derive from the provider being a model (registry model_hosts).
        let v = toml(
            r#"
            provider = "anthropic"
            scope = "org"
        "#,
        );
        let (c, rules, exposes, warning) = compile_connection(
            "anthropic",
            &v,
            &[],
            |_| true,
            |_| true,
            |p| (p == "anthropic").then(|| vec!["api.anthropic.com".to_string()]),
            |_| Vec::new(),
            |_| Vec::new(),
        )
        .unwrap();
        assert!(c.enabled);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0]["scope"], "org");
        assert_eq!(rules[0]["match"]["host"][0], "api.anthropic.com");
        assert_eq!(rules[0]["match"]["method"][0], "*");
        assert_eq!(rules[0]["inject"]["credential"], "anthropic");
        assert!(exposes.is_empty(), "models expose no env var");
        assert!(warning.is_none());
    }

    #[test]
    fn restricted_discord_connection_compiles_scoped_rules() {
        let v = toml(
            r#"
            provider = "discord"
            workers = ["dobby"]
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [restrict]
            channels = ["111", "222"]
        "#,
        );
        let dims = |p: &str| {
            if p == "discord" {
                vec!["servers".to_string(), "surfaces".to_string()]
            } else {
                Vec::new()
            }
        };
        let classes = |p: &str| {
            if p == "discord" {
                vec![
                    "public".to_string(),
                    "private".to_string(),
                    "dm".to_string(),
                ]
            } else {
                Vec::new()
            }
        };
        let (c, rules, _, _) = compile_connection(
            "discord",
            &v,
            &["dobby".to_string()],
            |_| true,
            |_| true,
            |_| None,
            dims,
            classes,
        )
        .unwrap();
        assert!(c.allows_surface("dobby", None, "111", SurfaceClass::Public));
        assert!(!c.allows_surface("dobby", None, "333", SurfaceClass::Public));
        // No edge for kdemo: nothing is admitted, not everything.
        assert!(!c.allows_surface("kdemo", None, "111", SurfaceClass::Public));
        // allow 111, allow 222, the DM-default class allow, deny unscoped
        // channels, deny guilds, broad allow
        assert_eq!(rules.len(), 6);
        assert_eq!(rules[0]["match"]["pathPrefix"], "/api/v10/channels/111");
        assert_eq!(rules[2]["match"]["channelClassIn"][0], "dm");
        assert_eq!(rules[3]["verdict"], "deny");
        assert_eq!(rules[5]["name"], "connection:discord");
        assert!(rules[5]["match"]["pathPrefix"].is_null());

        // A server restriction admits the whole guild: no channels deny.
        let v = toml(
            r#"
            provider = "discord"
            workers = ["dobby"]
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [restrict]
            servers = ["999"]
        "#,
        );
        let (c, rules, _, _) = compile_connection(
            "discord",
            &v,
            &["dobby".to_string()],
            |_| true,
            |_| true,
            |_| None,
            dims,
            classes,
        )
        .unwrap();
        assert!(c.allows_surface("dobby", Some("999"), "any-channel", SurfaceClass::Public));
        assert!(!c.allows_surface("dobby", Some("998"), "any-channel", SurfaceClass::Public));
        assert!(rules
            .iter()
            .all(|r| r["name"] != "connection:discord:deny-unscoped-channels"));
    }

    #[test]
    fn grant_tables_carry_per_worker_scopes() {
        let dims = |p: &str| {
            if p == "discord" {
                vec!["servers".to_string(), "surfaces".to_string()]
            } else {
                Vec::new()
            }
        };
        let classes = |p: &str| {
            if p == "discord" {
                vec![
                    "public".to_string(),
                    "private".to_string(),
                    "dm".to_string(),
                ]
            } else {
                Vec::new()
            }
        };
        let v = toml(
            r#"
            provider = "discord"
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [grant.dobby]
            servers = ["999"]
            [grant.kdemo]
            channels = ["111"]
        "#,
        );
        let (c, rules, exposes, _) = compile_connection(
            "discord",
            &v,
            &["dobby".to_string(), "kdemo".to_string()],
            |_| true,
            |_| true,
            |_| None,
            dims,
            classes,
        )
        .unwrap();
        // Each worker's edge is its own scope — no bleed between them.
        assert!(c.allows_surface("dobby", Some("999"), "x", SurfaceClass::Public));
        assert!(!c.allows_surface("kdemo", Some("999"), "x", SurfaceClass::Public));
        assert!(c.allows_surface("kdemo", None, "111", SurfaceClass::Public));
        assert!(!c.allows_surface("dobby", None, "111", SurfaceClass::Public));
        // Rules and exposures land per edge, in the worker's scope.
        assert!(rules.iter().any(
            |r| r["scope"] == "org/dobby" && r["match"]["pathPrefix"] == "/api/v10/guilds/999"
        ));
        assert!(rules
            .iter()
            .any(|r| r["scope"] == "org/kdemo"
                && r["match"]["pathPrefix"] == "/api/v10/channels/111"));
        assert_eq!(exposes.len(), 2);

        // An org edge is the fallback for workers without their own.
        let v = toml(
            r#"
            provider = "discord"
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [grant.org]
            servers = ["999"]
        "#,
        );
        let (c, rules, _, _) = compile_connection(
            "discord",
            &v,
            &[],
            |_| true,
            |_| true,
            |_| None,
            dims,
            classes,
        )
        .unwrap();
        assert!(c.applies_to("anyone"));
        assert!(c.allows_surface("anyone", Some("999"), "x", SurfaceClass::Public));
        assert!(rules.iter().any(|r| r["scope"] == "org"));

        // Identity-only: connected, granted to no one — legal, compiles to
        // nothing, admits nothing.
        let v = toml(
            r#"
            provider = "discord"
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
        "#,
        );
        let (c, rules, exposes, _) = compile_connection(
            "discord",
            &v,
            &[],
            |_| true,
            |_| true,
            |_| None,
            dims,
            classes,
        )
        .unwrap();
        assert!(c.grants.is_empty() && rules.is_empty() && exposes.is_empty());
        assert!(!c.applies_to("dobby"));

        // Mixing syntaxes is an error, and so is an unknown worker.
        let v = toml(
            r#"
            provider = "discord"
            workers = ["dobby"]
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [grant.dobby]
            servers = ["999"]
        "#,
        );
        let errors = compile_connection(
            "discord",
            &v,
            &["dobby".to_string()],
            |_| true,
            |_| true,
            |_| None,
            dims,
            classes,
        )
        .unwrap_err();
        assert!(errors.iter().any(|e| e.contains("not both")));
        let v = toml(
            r#"
            provider = "discord"
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [grant.ghost]
            servers = ["999"]
        "#,
        );
        let errors = compile_connection(
            "discord",
            &v,
            &[],
            |_| true,
            |_| true,
            |_| None,
            dims,
            classes,
        )
        .unwrap_err();
        assert!(errors
            .iter()
            .any(|e| e.contains("no such worker \"ghost\"")));
    }

    #[test]
    fn restrict_on_undeclared_dimension_is_an_error() {
        let v = toml(
            r#"
            provider = "github"
            scope = "org"
            hosts = ["api.github.com"]
            env = "GH_TOKEN"
            [restrict]
            channels = ["111"]
        "#,
        );
        let errors = compile_connection(
            "github",
            &v,
            &[],
            |_| true,
            |_| true,
            |_| None,
            |_| Vec::new(),
            |_| Vec::new(),
        )
        .unwrap_err();
        assert!(errors.iter().any(|e| e.contains("no scope dimension")));
    }

    #[test]
    fn host_dir_mount_parses_and_rw_warns() {
        let dir = tempfile::tempdir().unwrap();
        let v = toml(&format!(
            r#"
            kind = "host-dir"
            path = "{}"
            mode = "rw"
            workers = ["dobby"]
        "#,
            dir.path().display()
        ));
        let (m, warns) =
            compile_host_mount("notes", "host-dir", &v, &["dobby".to_string()]).unwrap();
        assert_eq!(m.kind, HostMountKind::Dir { rw: true });
        assert!(m.applies_to("dobby") && !m.applies_to("kdemo"));
        assert!(warns[0].contains("does not back up"));

        // ro is the default and warns about nothing
        let v = toml(&format!(
            r#"
            kind = "host-dir"
            path = "{}"
            scope = "org"
        "#,
            dir.path().display()
        ));
        let (m, warns) = compile_host_mount("notes", "host-dir", &v, &[]).unwrap();
        assert_eq!(m.kind, HostMountKind::Dir { rw: false });
        assert!(warns.is_empty());
    }

    #[test]
    fn host_repo_mount_requires_a_git_repo() {
        let dir = tempfile::tempdir().unwrap();
        let v = toml(&format!(
            r#"
            kind = "host-repo"
            path = "{}"
            write = "gated"
            scope = "org"
        "#,
            dir.path().display()
        ));
        let errors = compile_host_mount("proj", "host-repo", &v, &[]).unwrap_err();
        assert!(errors.iter().any(|e| e.contains("not a git repository")));

        std::fs::write(dir.path().join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let (m, _) = compile_host_mount("proj", "host-repo", &v, &[]).unwrap();
        assert_eq!(
            m.kind,
            HostMountKind::Repo {
                gated: true,
                branch: "main".into(),
                write_from: None
            }
        );

        // A gated repo declares its own write contract; nonsense and
        // dead-config placements are loud errors.
        let mut v2 = v.clone();
        let set = |v: &mut toml::Value, key: &str, val: &str| {
            v.as_table_mut()
                .unwrap()
                .insert(key.into(), toml::Value::String(val.into()));
        };
        set(&mut v2, "write_from", "any-run");
        let (m, _) = compile_host_mount("proj", "host-repo", &v2, &[]).unwrap();
        assert_eq!(
            m.kind,
            HostMountKind::Repo {
                gated: true,
                branch: "main".into(),
                write_from: Some("any-run".into())
            }
        );
        set(&mut v2, "write_from", "sometimes");
        let errors = compile_host_mount("proj", "host-repo", &v2, &[]).unwrap_err();
        assert!(errors.iter().any(|e| e.contains("write_from must be")));
        set(&mut v2, "write", "ro");
        set(&mut v2, "write_from", "clean-room");
        let errors = compile_host_mount("proj", "host-repo", &v2, &[]).unwrap_err();
        assert!(errors.iter().any(|e| e.contains("gated repos only")));
    }

    #[test]
    fn surface_classes_scope_and_the_dm_default() {
        let dims = |p: &str| {
            if p == "discord" {
                vec!["servers".to_string(), "surfaces".to_string()]
            } else {
                Vec::new()
            }
        };
        let classes = |p: &str| {
            if p == "discord" {
                vec![
                    "public".to_string(),
                    "private".to_string(),
                    "dm".to_string(),
                ]
            } else {
                Vec::new()
            }
        };
        let compile = |body: &str| {
            let v = toml(body);
            compile_connection(
                "discord",
                &v,
                &[],
                |_| true,
                |_| true,
                |_| None,
                dims,
                classes,
            )
        };

        // Classes admit their class; naming classes is exhaustive for DMs.
        let (c, rules, _, _) = compile(
            r#"
            provider = "discord"
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [grant.org]
            surfaces = ["public", "111"]
        "#,
        )
        .unwrap();
        assert!(c.allows_surface("w", Some("999"), "x", SurfaceClass::Public));
        assert!(!c.allows_surface("w", Some("999"), "x", SurfaceClass::Private));
        assert!(c.allows_surface("w", Some("999"), "111", SurfaceClass::Private)); // id admits
        assert!(!c.allows_surface("w", None, "d1", SurfaceClass::Dm)); // classes named, dm absent
        assert!(c.allows_surface("w", None, "111", SurfaceClass::Dm)); // a listed DM id admits
                                                                       // Unknown never matches a class entry.
        assert!(!c.allows_surface("w", Some("999"), "x", SurfaceClass::Unknown));
        // Classes compile to a channelClassIn allow (judged against the
        // listener's classification) backed by the /channels deny.
        assert!(rules
            .iter()
            .any(|r| r["name"] == "connection:discord:channel:111"));
        let class_rule = rules
            .iter()
            .find(|r| r["name"] == "connection:discord:surface-classes")
            .expect("class scope compiles a surface-classes rule");
        assert_eq!(class_rule["match"]["channelClassIn"][0], "public");
        assert!(rules
            .iter()
            .any(|r| r["name"] == "connection:discord:deny-unscoped-channels"));

        // An id-only scope keeps today's semantics: DMs pass by default.
        let (c, rules, _, _) = compile(
            r#"
            provider = "discord"
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [grant.org]
            surfaces = ["111"]
        "#,
        )
        .unwrap();
        assert!(c.allows_surface("w", None, "d1", SurfaceClass::Dm));
        assert!(!c.allows_surface("w", Some("999"), "x", SurfaceClass::Public));
        assert!(rules
            .iter()
            .any(|r| r["name"] == "connection:discord:deny-unscoped-channels"));
        // The gateway mirrors the DM default: ids-only still admits DM sends.
        let class_rule = rules
            .iter()
            .find(|r| r["name"] == "connection:discord:surface-classes")
            .expect("id-only scope still compiles the DM-default rule");
        assert_eq!(class_rule["match"]["channelClassIn"][0], "dm");

        // A dm-only scope: the worker exists nowhere in guild-space.
        let (c, _, _, _) = compile(
            r#"
            provider = "discord"
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [grant.org]
            surfaces = ["dm"]
        "#,
        )
        .unwrap();
        assert!(c.allows_surface("w", None, "d1", SurfaceClass::Dm));
        assert!(!c.allows_surface("w", Some("999"), "x", SurfaceClass::Public));

        // Servers-only: DMs still pass (no classes named).
        let (c, _, _, _) = compile(
            r#"
            provider = "discord"
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [grant.org]
            servers = ["999"]
        "#,
        )
        .unwrap();
        assert!(c.allows_surface("w", None, "d1", SurfaceClass::Dm));

        // A class in the wrong dim, or one the provider doesn't classify,
        // is a loud config error.
        let errors = compile(
            r#"
            provider = "discord"
            hosts = ["discord.com"]
            env = "DISCORD_TOKEN"
            [grant.org]
            servers = ["dm"]
        "#,
        )
        .unwrap_err();
        assert!(errors.iter().any(|e| e.contains("belongs in surfaces")));
    }

    #[test]
    fn host_mount_names_must_be_path_safe() {
        let dir = tempfile::tempdir().unwrap();
        let v = toml(&format!(
            r#"
            kind = "host-dir"
            path = "{}"
            scope = "org"
        "#,
            dir.path().display()
        ));
        let errors = compile_host_mount("Bad Name", "host-dir", &v, &[]).unwrap_err();
        assert!(errors
            .iter()
            .any(|e| e.contains("path-safe") || e.contains("lowercase")));
    }

    #[test]
    fn connection_without_secret_is_disabled_not_broken() {
        let v = toml(
            r#"
            provider = "github"
            scope = "org"
            hosts = ["api.github.com"]
            env = "GH_TOKEN"
        "#,
        );
        let (c, rules, exposes, warning) = compile_connection(
            "github",
            &v,
            &[],
            |_| true,
            |_| false,
            |_| None,
            |_| Vec::new(),
            |_| Vec::new(),
        )
        .unwrap();
        assert!(!c.enabled);
        assert!(rules.is_empty() && exposes.is_empty());
        assert!(warning.unwrap().contains("disabled"));
    }

    #[test]
    fn connection_validation_catches_each_failure_mode() {
        let v = toml(
            r#"
            provider = "nope"
            workers = ["ghost"]
            env = ""
        "#,
        );
        let errors = compile_connection(
            "acme",
            &v,
            &["dobby".to_string()],
            |p| p == "github",
            |_| true,
            |_| None,
            |_| Vec::new(),
            |_| Vec::new(),
        )
        .unwrap_err();
        assert!(errors.iter().any(|e| e.contains("unknown provider")));
        assert!(errors
            .iter()
            .any(|e| e.contains("no such worker \"ghost\"")));
        assert!(errors.iter().any(|e| e.contains("needs hosts")));
        assert!(errors.iter().any(|e| e.contains("needs env")));
    }

    #[test]
    fn expose_validation_catches_each_failure_mode() {
        let vault = |name: &str| name == "github";

        // Well-formed, distinct workers sharing an env name: fine.
        let mut errors = Vec::new();
        let ok = [
            expose("org/a", "github", "GH_TOKEN"),
            expose("org/b", "github", "GH_TOKEN"),
        ];
        validate_exposes(&ok, vault, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");

        // Reserved wiring, bad shape, unknown credential, org-scope duplicate.
        let mut errors = Vec::new();
        let bad = [
            expose("org", "github", "HTTP_PROXY"),
            expose("org", "github", "ROSTER_X"),
            expose("org", "github", "lower"),
            expose("org", "nope", "A_TOKEN"),
            expose("org", "github", "B_TOKEN"),
            expose("org/a", "github", "B_TOKEN"),
        ];
        validate_exposes(&bad, vault, &mut errors);
        assert_eq!(errors.len(), 5, "{errors:?}");
        assert!(errors
            .iter()
            .any(|e| e.contains("reserved") && e.contains("HTTP_PROXY")));
        assert!(errors
            .iter()
            .any(|e| e.contains("reserved") && e.contains("ROSTER_X")));
        assert!(errors.iter().any(|e| e.contains("UPPER_SNAKE_CASE")));
        assert!(errors.iter().any(|e| e.contains("no \"nope\" credential")));
        assert!(errors.iter().any(|e| e.contains("claimed twice")));
    }
}
