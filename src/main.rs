//! Roster — the trusted host-side control plane, one binary (D20: the language
//! boundary is the trust boundary; TS lives only in the box). The command
//! grammar is the product thesis — rented intelligence, owned governance:
//!
//!   roster server …       the owned machinery: daemon, config, desk, run log
//!   roster connection …   the org's relationships with external services
//!   roster channel …      the rooms it serves — each one a mind: work, trust, store

mod action;
mod channel;
mod cli;
mod config;
mod credential;
mod gateway;
mod mind;
mod paths;
mod run;
mod statefile;
mod util;
mod work;

use clap::{Parser, Subcommand};

const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("ROSTER_BUILD"), ")");

#[derive(Parser)]
#[command(
    name = "roster",
    version = VERSION,
    about = "roster — rented intelligence, owned governance",
    after_help = "quickstart: roster talk   (opens a chat in your own terminal room)"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Initialize the deployment: config, data, and state roots (XDG)
    Init,
    /// The owned machinery: daemon, config, approval desk, run log
    #[command(
        arg_required_else_help = true,
        after_help = "glossary: a box is the sandboxed container one session runs in; a gate is a \
                      proposed action awaiting your approval; a grant is an egress rule in org.toml; \
                      an exposure is a credential env var a grant injects; a listener connects \
                      this deployment's bot to a chat platform, declared with `listen` on its \
                      connection"
    )]
    Server {
        #[command(subcommand)]
        cmd: Option<ServerCmd>,
    },
    /// Connections to external services: catalog, add, inspect, remove
    #[command(arg_required_else_help = true)]
    Connection {
        #[command(subcommand)]
        cmd: Option<ConnectionCmd>,
    },
    #[command(subcommand, hide = true)]
    Credential(CredentialCmd),
    /// The pre-channel spelling — every verb points at its `roster channel` form
    #[command(hide = true)]
    Worker {
        #[command(subcommand)]
        cmd: Option<WorkerCmd>,
    },
    /// The rooms this deployment serves — each one a mind
    #[command(
        arg_required_else_help = true,
        after_help = "glossary: a surface is a platform-native place this deployment exists — a \
                      Discord channel, a Slack DM, your terminal; a channel is the mind roster \
                      keeps for it: its history, purpose, trust, store, queue, memory and \
                      knowledge. Trusting a channel lets its participants administer (approve \
                      gates, edit purpose) and sends replies without gating — `actions` is the \
                      separate per-action trust ladder. Standing marks whose work a task is \
                      (owner: always runs; proactive: paced by budgets); a box is the sandboxed \
                      container one session runs in; a gate is a proposed action awaiting your \
                      approval; a gated repo lands changes through a validated push"
    )]
    Channel {
        #[command(subcommand)]
        cmd: Option<ChannelCmd>,
    },
    /// Talk in a room right here in the terminal — a trusted chat channel
    Talk {
        /// A channel to talk in (omit: your own terminal room)
        name: Option<String>,
        /// Wind a quiet session down after this many seconds (the
        /// conversation stays open; your next message wakes a fresh one)
        #[arg(long, default_value_t = 300)]
        idle: u64,
    },
    /// Generate shell completions (bash, zsh, fish, …) to stdout
    Completions {
        /// The shell to generate for
        shell: clap_complete::Shell,
    },
}

#[derive(Subcommand)]
enum ServerCmd {
    /// Run the daemon in the foreground: gateway, task dispatch, channel listeners
    #[command(alias = "run")]
    Start {
        /// Max concurrent boxes
        #[arg(long, default_value_t = 3)]
        cap: usize,
        /// Skip channel listeners (dev: never double-connect a bot)
        #[arg(long)]
        no_listen: bool,
        /// Fire due triggers, drain due tasks, then exit
        #[arg(long)]
        once: bool,
        /// Gateway listen address (default: loopback + the docker bridge;
        /// pass 0.0.0.0:7300 to listen on every interface)
        #[arg(long)]
        addr: Option<String>,
    },
    /// Daemon health: components, queue, gates, compiled config
    Status {
        /// Machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Parse and check all config; print every error (config loads live)
    #[command(alias = "deploy")]
    Validate,
    /// The approval desk: what is pending your approval; inspect, approve, deny
    #[command(alias = "gates", arg_required_else_help = true)]
    Approvals {
        #[command(subcommand)]
        cmd: Option<ApprovalsCmd>,
    },
    /// The pre-promotion spelling of `roster channel` — same commands
    #[command(hide = true, arg_required_else_help = true)]
    Channel {
        #[command(subcommand)]
        cmd: Option<ChannelCmd>,
    },
    /// The run log: every session, whoever it was attributed to
    #[command(arg_required_else_help = true)]
    Runs {
        #[command(subcommand)]
        cmd: Option<RunsCmd>,
    },
}

#[derive(Subcommand)]
enum ApprovalsCmd {
    /// What is pending your approval
    Ls {
        /// Machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// The exact action that would execute (charter/code gates show a diff)
    Show {
        /// Gate id (any unique prefix)
        id: String,
    },
    /// Approve and execute the gated action idempotently
    Approve {
        /// Gate id (any unique prefix)
        id: String,
        /// Note recorded with the decision
        note: Option<String>,
    },
    /// Record the refusal
    Deny {
        /// Gate id (any unique prefix)
        id: String,
        /// Note recorded with the decision
        note: Option<String>,
    },
}

#[derive(Subcommand)]
enum ChannelCmd {
    /// Declare a room this deployment serves, under a name you pick
    Add {
        /// A name for the channel (lowercase letters, digits, dashes)
        slug: String,
        /// The platform surface id it serves (a Discord/Slack channel id)
        surface_id: String,
    },
    /// All configured channels
    Ls {
        /// Machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// One channel's settings, readable
    Show {
        /// Channel id (see: roster channel ls)
        channel_id: String,
    },
    /// Trust a channel: its participants may administer; replies need no gate
    Trust {
        /// Channel id (see: roster channel ls)
        channel_id: String,
    },
    /// Untrust a channel: participants are content-only
    Untrust {
        /// Channel id (see: roster channel ls)
        channel_id: String,
    },
    /// Tune a setting (just the id: list keys, allowed values, current values)
    #[command(
        after_help = "Settings:\n  mode  all | mention\n        all = every message wakes a run\n        mention = only a DM or @mention wakes a run"
    )]
    Set {
        /// Channel id (see: roster channel ls)
        channel_id: String,
        /// A settings key (omit to list them all)
        key: Option<String>,
        /// The new value (omit to list keys and values)
        value: Option<String>,
    },
    /// Link surfaces into one conversation: shared history, purpose, trust,
    /// store. v1 links 1:1 surfaces only (DMs, your terminal)
    Link {
        /// A name for the linked channel (or an existing linked channel to extend)
        name: String,
        /// Surface ids to link (see: roster channel ls)
        #[arg(required = true)]
        surfaces: Vec<String>,
    },
    /// Remove a surface from its linked channel — the channel and its
    /// material stay with the remaining members; nothing is un-shared
    Unlink {
        /// The surface id to unlink
        surface_id: String,
    },
    /// One governed session in this room, now, bypassing the queue
    Run {
        /// The channel to run in
        channel_id: String,
        /// Wall-clock ceiling in minutes
        #[arg(long, default_value_t = 30.0)]
        ceiling: f64,
        /// The prompt (bare words are joined)
        #[arg(required = true, value_name = "PROMPT")]
        prompt: Vec<String>,
    },
    /// Its durable work: add, relay, ls, show, requeue
    #[command(arg_required_else_help = true)]
    Task {
        #[command(subcommand)]
        cmd: Option<TaskCmd>,
    },
    /// Per-action trust: grants, earned history, promotion rules
    ///
    /// Not `trust` — that is the channel's security designation. This is the
    /// ladder an action climbs by being approved.
    Actions {
        /// The channel's name
        channel_id: String,
        /// Machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Print the knowledge repo path (then use git)
    Knowledge {
        /// The channel's name
        channel_id: String,
    },
    /// Restore this room's store from a snapshot (default: the newest)
    Restore {
        /// The channel's name
        channel_id: String,
        /// Snapshot name (see --list); omit for the newest
        #[arg(long)]
        from: Option<String>,
        /// List available snapshots and exit
        #[arg(long)]
        list: bool,
    },
    /// Delete a channel: drop its settings, archive its history and stores
    Rm {
        /// Channel id (see: roster channel ls)
        channel_id: String,
        /// Skip the confirmation prompt
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum ConnectionCmd {
    /// List services available to connect, grouped by what connecting gives you
    Catalog,
    /// Connect a service (bare: guided session — pick from the catalog or declare)
    Add {
        /// Service from the connection catalog (omit for the guided session)
        #[arg(value_name = "SERVICE")]
        service: Option<String>,
        /// Also grant to this channel (repeatable); omit to connect without granting
        #[arg(long = "channel", alias = "worker")]
        worker: Vec<String>,
        /// Org-wide: every current and future channel (the explicit escalation)
        #[arg(long)]
        org: bool,
        /// Connection and secret name when it differs from the service
        #[arg(long)]
        name: Option<String>,
        /// Allowed hostname (repeatable; required for services outside the catalog)
        #[arg(long)]
        host: Vec<String>,
        /// Header template, for example: "Authorization: Bearer {token}"
        #[arg(long)]
        header: Option<String>,
        /// Environment variable exposed inside the box (default: <NAME>_TOKEN)
        #[arg(long)]
        env: Option<String>,
        /// Allowed HTTP method (repeatable; default: every method)
        #[arg(long)]
        method: Vec<String>,
        /// Which use(s) to set up on a multi-use provider (channel, capability)
        #[arg(long = "use", value_name = "USE")]
        uses: Vec<String>,
        /// Auth method when the provider offers several (api_key, oauth)
        #[arg(long)]
        auth: Option<String>,
        /// Interview for an unknown service; OAuth knowledge lands in providers.toml
        #[arg(long)]
        declare: bool,
        /// Test the stored credential against the live service before finishing
        #[arg(long)]
        verify: bool,
    },
    /// Make a connection available to a channel (the restriction rides on the edge)
    Grant {
        /// Connection name (see: roster connection ls)
        name: String,
        /// Channel to grant to (or --org for the fleet-wide edge)
        #[arg(value_name = "CHANNEL")]
        worker: Option<String>,
        /// Fleet-wide edge: every current and future channel
        #[arg(long)]
        org: bool,
        /// Scope this edge to provider dimensions, e.g. servers=111,222 or
        /// surfaces=public,dm — ids and classes mix; naming classes is
        /// exhaustive, so surfaces=public means no DMs (repeatable)
        #[arg(long, value_name = "DIM=IDS")]
        restrict: Vec<String>,
    },
    /// Withdraw a channel's edge on a connection (the connection stays)
    Revoke {
        /// Connection name (see: roster connection ls)
        name: String,
        /// Channel whose edge to withdraw (or --org for the fleet-wide edge)
        #[arg(value_name = "CHANNEL")]
        worker: Option<String>,
        /// The fleet-wide edge
        #[arg(long)]
        org: bool,
    },
    /// Every connection, its use(s) — capability, channel, model — and state
    Ls {
        /// Machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Delete the secret and, on confirm, the connection file with its edges
    Rm {
        /// Connection name (see: roster connection ls)
        name: String,
    },
}

/// Retired: the one noun is `connection` (docs/connections.md). Each
/// arm points at its replacement and exits nonzero.
#[derive(Subcommand)]
enum CredentialCmd {
    #[command(hide = true)]
    Add { provider: String },
    #[command(hide = true)]
    Ls {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum WorkerCmd {
    /// Scaffold a worker: spec, identity, knowledge repo
    #[command(alias = "init")]
    Add {
        /// The new worker's name (lowercase letters/numbers/hyphens)
        name: String,
    },
    /// List workers and their state
    Ls {
        /// Machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// One worker: spec, budgets and spend, queue, gates, store
    Show {
        /// The worker's name
        name: String,
        /// Machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Per-action trust: grants, earned history, promotion rules
    Trust {
        /// The worker's name
        name: String,
        /// Machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// One governed session, now, bypassing the queue
    Run {
        /// The worker to run
        name: String,
        /// Wall-clock ceiling in minutes
        #[arg(long, default_value_t = 30.0)]
        ceiling: f64,
        /// The prompt (bare words are joined)
        #[arg(required = true, value_name = "PROMPT")]
        prompt: Vec<String>,
    },
    /// Retire a worker: archive its spec, store, and history (never deletes)
    Rm {
        /// The worker to retire
        name: String,
        /// Skip the typed-name confirmation
        #[arg(long)]
        yes: bool,
    },
    /// Scripted stdin session, one message per turn (conversations: roster talk)
    Chat {
        /// The worker to chat with
        name: String,
        /// End after this much quiet, in seconds
        #[arg(long, default_value_t = 20)]
        idle: u64,
    },
    /// Its durable work: add, relay, ls, show, requeue (bare: ls)
    Task {
        #[command(subcommand)]
        cmd: Option<TaskCmd>,
    },
    /// Print the knowledge repo path (then use git)
    Knowledge {
        /// The worker's name
        name: String,
    },
    /// Restore the worker's store from a snapshot (default: the newest)
    Restore {
        /// The worker's name
        name: String,
        /// Snapshot name (see --list); omit for the newest
        #[arg(long)]
        from: Option<String>,
        /// Restore only this conversation's channel store
        #[arg(long)]
        channel: Option<String>,
        /// List available snapshots and exit
        #[arg(long)]
        list: bool,
    },
}

#[derive(Subcommand)]
enum TaskCmd {
    /// File a task for a channel
    Add {
        /// The worker to file it for
        worker: String,
        /// Wall-clock ceiling in minutes
        #[arg(long, default_value_t = 30.0)]
        ceiling: f64,
        /// File as proactive: waits out spent budget windows (owner-filed work always runs)
        #[arg(long)]
        proactive: bool,
        /// The prompt (bare words are joined)
        #[arg(required = true, value_name = "PROMPT")]
        prompt: Vec<String>,
    },
    /// File an inbound message as a task (framed as untrusted content)
    Relay {
        /// The worker to relay it to
        worker: String,
        /// Sender label recorded with the task
        #[arg(long)]
        from: Option<String>,
        /// The message (bare words are joined)
        #[arg(required = true, value_name = "MESSAGE")]
        message: Vec<String>,
    },
    /// List tasks — queued, recurring, and recent outcomes
    Ls {
        /// Only this channel's tasks (omit for every channel)
        worker: Option<String>,
        /// Machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Inspect a task: state, gates, journal, prompt
    Show {
        /// Task id (any unique prefix; journaled tasks need the exact id)
        id: String,
    },
    /// Put a stuck, failed, or finished task back to waiting
    Requeue {
        /// Task id (any unique prefix; journaled tasks need the exact id)
        id: String,
    },
}

#[derive(Subcommand)]
enum RunsCmd {
    /// List past sessions, whoever they were attributed to
    Ls {
        /// Only sessions attributed to this channel
        #[arg(long = "channel", alias = "worker")]
        worker: Option<String>,
        /// Show at most this many
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// One session: transcript, journal, knowledge commits, files
    Show {
        /// Run id (any unique prefix)
        run: String,
    },
    /// The exact compiled prompts a session saw
    Context {
        /// Run id (any unique prefix)
        run: String,
        /// Every turn, not just the last
        #[arg(long)]
        all: bool,
    },
}

#[tokio::main]
async fn main() {
    // Die quietly on a closed pipe (`roster … | head`) instead of panicking:
    // Rust ignores SIGPIPE by default, turning EPIPE into a println panic.
    //
    // NEVER for the daemon. `server start` writes into box stdin pipes and
    // reads box stdout; a box dying mid-turn makes EPIPE routine, and with
    // SIG_DFL the whole daemon dies of SIGPIPE — which systemd counts as a
    // CLEAN exit, so even Restart=on-failure won't bring it back. The
    // daemon keeps Rust's default (EPIPE as an io::Error the session loop
    // already handles); the CLI keeps the quiet-pipe behavior.
    #[cfg(unix)]
    {
        let is_daemon = matches!(
            (
                std::env::args().nth(1).as_deref(),
                std::env::args().nth(2).as_deref()
            ),
            (Some("server"), Some("start" | "run"))
        );
        if !is_daemon {
            unsafe {
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            }
        }
    }

    // Old top-level commands point at their new home instead of half-working:
    // the argument shapes changed (positional workers, merged daemons), so a
    // silent translation could misparse. One clear error, one clear fix.
    if let Some(first) = std::env::args().nth(1) {
        if let Some(new_home) = legacy_pointer(&first) {
            eprintln!("roster: `roster {first}` has moved — use: {new_home}");
            std::process::exit(2);
        }
    }

    let cli = Cli::parse();
    // No first-run ceremony: the deployment roots and a starter org.toml
    // exist by the time any command needs them (idempotent, quiet). The
    // explicit `roster init` narrates its own work instead — pre-creating
    // here would make it report "kept" for files it just wrote.
    if !matches!(cli.command, Cmd::Init) {
        if let Err(e) = cli::init::ensure() {
            eprintln!("roster: could not initialize the deployment roots: {e}");
            std::process::exit(1);
        }
    }
    let result: Result<(), Box<dyn std::error::Error>> = match cli.command {
        Cmd::Init => cli::init::run(),
        Cmd::Server { cmd } => match cmd {
            None => unreachable!("clap prints server help when its subcommand is omitted"),
            Some(ServerCmd::Start {
                cap,
                no_listen,
                once,
                addr,
            }) => cli::server::run(cap, once, no_listen, addr.as_deref()).await,
            Some(ServerCmd::Status { json }) => cli::server::status(json).await,
            Some(ServerCmd::Validate) => cli::server::validate(),
            Some(ServerCmd::Approvals { cmd }) => match cmd {
                None => {
                    unreachable!("clap prints approvals help when its subcommand is omitted")
                }
                Some(ApprovalsCmd::Ls { json }) => cli::approvals::ls(json),
                Some(ApprovalsCmd::Show { id }) => cli::approvals::show(&id),
                Some(ApprovalsCmd::Approve { id, note }) => {
                    cli::approvals::approve(&id, note.as_deref()).await
                }
                Some(ApprovalsCmd::Deny { id, note }) => cli::approvals::deny(&id, note.as_deref()),
            },
            Some(ServerCmd::Channel { cmd }) => run_channel_cmd(cmd).await,
            Some(ServerCmd::Runs { cmd }) => match cmd {
                None => unreachable!("clap prints runs help when its subcommand is omitted"),
                Some(RunsCmd::Ls {
                    worker,
                    limit,
                    json,
                }) => cli::runs::ls(worker.as_deref(), limit, json),
                Some(RunsCmd::Show { run }) => cli::runs::show(&run),
                Some(RunsCmd::Context { run, all }) => cli::runs::context(&run, all),
            },
        },
        Cmd::Connection { cmd } => match cmd {
            None => unreachable!("clap prints connection help when its subcommand is omitted"),
            Some(ConnectionCmd::Catalog) => cli::connections::catalog(),
            Some(ConnectionCmd::Add {
                service,
                worker,
                org,
                name,
                host,
                header,
                env,
                method,
                uses,
                auth,
                declare,
                verify,
            }) => match service {
                Some(service) => {
                    cli::connections::connect(
                        service,
                        cli::connections::ConnectOptions {
                            workers: worker,
                            org,
                            alias: name,
                            hosts: host,
                            header,
                            env,
                            methods: method,
                            uses,
                            auth,
                            declare,
                            verify,
                        },
                    )
                    .await
                }
                None if org
                    || !worker.is_empty()
                    || name.is_some()
                    || !host.is_empty()
                    || header.is_some()
                    || env.is_some()
                    || !method.is_empty()
                    || !uses.is_empty()
                    || auth.is_some() =>
                {
                    Err("connection options require a service name".into())
                }
                None => cli::connections::guided().await,
            },
            Some(ConnectionCmd::Grant {
                name,
                worker,
                org,
                restrict,
            }) => cli::connections::grant(&name, worker, org, &restrict),
            Some(ConnectionCmd::Revoke { name, worker, org }) => {
                cli::connections::revoke(&name, worker, org)
            }
            Some(ConnectionCmd::Ls { json }) => cli::connections::ls(json),
            Some(ConnectionCmd::Rm { name }) => cli::connections::rm(&name),
        },
        Cmd::Credential(cmd) => match cmd {
            CredentialCmd::Add { provider } => Err(format!(
                "`roster credential add` has retired — run: roster connection add {provider}"
            )
            .into()),
            CredentialCmd::Ls { .. } => {
                Err("`roster credential ls` has retired — run: roster connection ls".into())
            }
        },
        Cmd::Channel { cmd } => run_channel_cmd(cmd).await,
        Cmd::Talk { name, idle } => match name {
            Some(name) => run::session::talk(&name, idle).await,
            None => talk_bare(idle).await,
        },
        Cmd::Completions { shell } => {
            use clap::CommandFactory;
            clap_complete::generate(shell, &mut Cli::command(), "roster", &mut std::io::stdout());
            Ok(())
        }
        // The worker noun is retired: a channel is a mind now, so every one
        // of these verbs is about a room. Point, never half-work — a command
        // that silently did something slightly different would be worse than
        // one that does nothing.
        Cmd::Worker { cmd } => {
            let (was, now) = match &cmd {
                None | Some(WorkerCmd::Ls { .. }) => ("worker ls", "roster channel ls"),
                Some(WorkerCmd::Add { .. }) => (
                    "worker add",
                    "roster channel add <name> <surface-id>  (you add a room, not a colleague)",
                ),
                Some(WorkerCmd::Show { .. }) => ("worker show", "roster channel show <channel>"),
                Some(WorkerCmd::Trust { .. }) => (
                    "worker trust",
                    "roster channel actions <channel>  (`channel trust` is the security designation)",
                ),
                Some(WorkerCmd::Run { .. }) => ("worker run", "roster channel run <channel> \"…\""),
                Some(WorkerCmd::Rm { .. }) => ("worker rm", "roster channel rm <channel>"),
                Some(WorkerCmd::Chat { .. }) => (
                    "worker chat",
                    "roster talk  (a session with no room cannot exist — the room is the mind)",
                ),
                Some(WorkerCmd::Task { .. }) => ("worker task", "roster channel task …"),
                Some(WorkerCmd::Knowledge { .. }) => {
                    ("worker knowledge", "roster channel knowledge <channel>")
                }
                Some(WorkerCmd::Restore { .. }) => {
                    ("worker restore", "roster channel restore <channel>")
                }
            };
            Err(format!("`roster {was}` is retired — use: {now}").into())
        }
    };

    if let Err(e) = result {
        eprintln!("roster: {e}");
        std::process::exit(1);
    }
}

/// `roster talk` with no worker named: on a fresh deployment scaffold "elf"
/// and start talking — the zero-config first conversation. Otherwise show the
/// talk help and who is available.
/// One handler for both spellings: `roster channel …` (the noun's home) and
/// `roster server channel …` (the pre-promotion path, kept as an alias).
fn run_task_cmd(cmd: Option<TaskCmd>) -> Result<(), Box<dyn std::error::Error>> {
    match cmd {
        None => unreachable!("clap prints task help when its subcommand is omitted"),
        Some(TaskCmd::Add {
            worker,
            ceiling,
            proactive,
            prompt,
        }) => cli::task::add(&worker, ceiling, proactive, prompt.join(" ")),
        Some(TaskCmd::Relay {
            worker,
            from,
            message,
        }) => channel::relay::run(&worker, from.as_deref(), message.join(" ")),
        Some(TaskCmd::Ls { worker, json }) => cli::task::ls(worker.as_deref(), json),
        Some(TaskCmd::Show { id }) => cli::task::show(&id),
        Some(TaskCmd::Requeue { id }) => cli::task::requeue(&id),
    }
}

async fn run_channel_cmd(cmd: Option<ChannelCmd>) -> Result<(), Box<dyn std::error::Error>> {
    match cmd {
        None => unreachable!("clap prints channel help when its subcommand is omitted"),
        Some(ChannelCmd::Add { slug, surface_id }) => cli::channel::add(&slug, &surface_id),
        Some(ChannelCmd::Ls { json }) => cli::channel::ls(json),
        Some(ChannelCmd::Show { channel_id }) => cli::channel::show(&channel_id),
        Some(ChannelCmd::Trust { channel_id }) => cli::channel::set_trust(&channel_id, true),
        Some(ChannelCmd::Untrust { channel_id }) => cli::channel::set_trust(&channel_id, false),
        Some(ChannelCmd::Set {
            channel_id,
            key,
            value,
        }) => match (key, value) {
            (Some(key), Some(value)) => cli::channel::set(&channel_id, &key, &value),
            _ => cli::channel::set_help(&channel_id),
        },
        Some(ChannelCmd::Link { name, surfaces }) => cli::channel::link(&name, &surfaces),
        Some(ChannelCmd::Unlink { surface_id }) => cli::channel::unlink(&surface_id),
        Some(ChannelCmd::Run {
            channel_id,
            ceiling,
            prompt,
        }) => run::boxed::run_once(&channel_id, ceiling, prompt.join(" ")).await,
        Some(ChannelCmd::Task { cmd }) => run_task_cmd(cmd),
        Some(ChannelCmd::Actions { channel_id, json }) => cli::mind::trust(&channel_id, json),
        Some(ChannelCmd::Knowledge { channel_id }) => cli::knowledge::run(&channel_id),
        Some(ChannelCmd::Restore {
            channel_id,
            from,
            list,
        }) => cli::mind::restore(&channel_id, from.as_deref(), list),
        Some(ChannelCmd::Rm { channel_id, yes }) => cli::channel::rm(&channel_id, yes),
    }
}

/// Bare `roster talk` opens the operator's own terminal room. There is one
/// identity per deployment, so there is nobody to choose between — the only
/// question is which room, and your shell is a room of its own.
async fn talk_bare(idle: u64) -> Result<(), Box<dyn std::error::Error>> {
    run::session::talk("", idle).await
}

/// Where each retired command lives now. Kept until the muscle memory fades.
/// Every target here must be a command the current grammar actually accepts:
/// pointing at another retired name is a dead end that costs two attempts
/// instead of one.
fn legacy_pointer(first: &str) -> Option<&'static str> {
    Some(match first {
        "imp" | "worker" => {
            "roster channel <add|ls|show|trust|run|task|actions|knowledge>  (one channel is one mind)"
        }
        "serve" => "roster server start",
        "supervise" => "roster server start  (the daemons merged; --cap and --once moved there)",
        "listen" => "roster server start  (a bot's listener starts from `listen` on its connection)",
        "deploy" => "roster server validate  (config loads live — there is no deploy step)",
        "gates" => "roster server approvals <ls|show|approve|deny>",
        "connect" => "roster connection add <provider>",
        "create" => "roster channel add <name> <surface-id>",
        "queue" => "roster channel task <add|relay|ls|show|requeue>",
        "relay" => "roster channel task relay <channel> \"<message>\"",
        "knowledge" => "roster channel knowledge <channel>",
        "box" => "roster channel run <channel> \"<prompt>\"",
        "session" | "chat" => "roster talk  (one identity — a session is a room, and your shell is one)",
        "runs" => "roster server runs <ls|show|context>",
        "agent" => {
            "roster talk / roster channel run, roster server runs  (sessions belong to rooms; the log to the server)"
        }
        _ => return None,
    })
}

#[cfg(test)]
mod cli_tests {
    use super::*;
    use clap::error::ErrorKind;

    fn assert_scoped_help(args: &[&str], usage: &str) {
        match Cli::try_parse_from(args) {
            Err(error) => {
                assert_eq!(
                    error.kind(),
                    ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
                );
                assert!(
                    error.to_string().contains(usage),
                    "help for {args:?} did not contain {usage:?}"
                );
            }
            Ok(_) => panic!("{args:?} parsed without the required subcommand"),
        }
    }

    #[test]
    fn bare_command_groups_print_their_scoped_help() {
        for (args, usage) in [
            (&["roster", "server"][..], "Usage: roster server [COMMAND]"),
            (
                &["roster", "connection"][..],
                "Usage: roster connection [COMMAND]",
            ),
            (
                &["roster", "channel"][..],
                "Usage: roster channel [COMMAND]",
            ),
            (
                &["roster", "server", "approvals"][..],
                "Usage: roster server approvals [COMMAND]",
            ),
            (
                &["roster", "server", "runs"][..],
                "Usage: roster server runs [COMMAND]",
            ),
            (
                &["roster", "server", "channel"][..],
                "Usage: roster server channel [COMMAND]",
            ),
            (
                &["roster", "channel", "task"][..],
                "Usage: roster channel task [COMMAND]",
            ),
        ] {
            assert_scoped_help(args, usage);
        }
    }
}
