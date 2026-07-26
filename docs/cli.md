# CLI reference

The `roster` binary is the whole product: the daemon, the approval desk, and
every admin operation are subcommands of one executable. The grammar mirrors
the product thesis — *rented intelligence, owned governance*:

- **`roster server …`** — the owned machinery: the daemon, config validation,
  the approval desk, and the run log (every session, whoever ran it).
- **`roster connection …`** — the org's relationships with external
  services: one noun for capabilities, bots, and model providers.
- **`roster channel …`** — the rooms this deployment serves, each one a mind:
  designation, settings, its durable task queue, its store and knowledge —
  and running a session in one, directly.
- **`roster talk`** — the same conversation model in your own terminal.

Conventions, everywhere:

- `roster help <cmd…>` and `-h/--help` work on every node.
- `-V/--version` prints the release plus the git build hash, so a stale
  running daemon can be told apart from the binary you just built.
- IDs (tasks, gates, runs) accept any unique prefix.
- Listings — `ls`, `server status`, `channel actions` — take `--json` for
  scripting.
- Unknown `--flags` are always errors, never prompt text.

## The tree

```
init              create the config/data/state roots (XDG; idempotent)
talk              [<channel>] [--idle SECS]  talk in a room, right here

server start      [--cap N] [--once] [--no-listen] [--addr HOST:PORT]
server status     [--json]
server validate   parse + check all config, print every error
server approvals  ls [--json] | show <id> | approve <id> [note] | deny <id> [note]
server runs       ls [--worker <channel>] [--limit N] [--json]
                  | show <run> | context <run> [--all]

channel add       <slug> <surface-id>
channel ls        [--json]
channel show      <slug>
channel trust     <slug>  |  untrust <slug>
channel set       <slug> [<key> <value>]      keys: mode
channel link      <name> <surface>..  |  unlink <surface>
channel run       <slug> [--ceiling M] "<prompt>"
channel task      add <slug> [--ceiling M] [--proactive] "<prompt>"
                  | relay <slug> [--from WHO] "<message>"
                  | ls [slug] [--json] | show <id> | requeue <id>
channel actions   <slug> [--json]
channel knowledge <slug>
channel restore   <slug> [--from SNAPSHOT] [--list]
channel rm        <slug> [--yes]

connection catalog
connection add    [<service>] [--worker <channel>].. [--org] [--name NAME]
                  [--host H].. [--header TEMPLATE] [--env VAR] [--method M]..
                  [--use U].. [--auth A] [--declare] [--verify]
connection grant  <name> <channel>|--org [--restrict DIM=IDS]..
connection revoke <name> <channel>|--org
connection ls     [--json]
connection rm     <name>

completions       <shell>   shell completions to stdout (bash, zsh, fish, …)
```

A bare command group prints its scoped help. Name the read-only action
explicitly: `roster server status`, `roster channel ls`,
`roster connection ls`, `roster server approvals ls`,
`roster server runs ls`, or `roster channel task ls`.

## `roster init`

Creates the three deployment roots (config, data, state — see
[layout.md](layout.md)) and seeds a starter `org.toml` and the deployment's
`identity.md`. Idempotent: it fills in anything missing and never overwrites
what exists.

## `roster talk`

Your terminal as a room — the Discord/Slack interaction model without leaving
the shell. Bare, `roster talk` opens (or resumes) your own durable terminal
channel, `term-<you>`: trusted like a DM, history recorded under
`data/channels/`, a purpose the worker can propose, its own store and memory,
and warm-session turns. Name a channel — `roster talk ops` — and you enter
*that* room instead, with its history and everything it has accumulated.
Replies print straight to your terminal; Ctrl-D ends the session immediately.
`--idle SECS` (default 300) ends it after that much quiet. See
[channels.md](channels.md).

## `roster server`

**`server start`** (alias: `server run`) runs the one daemon in the
foreground: the gateway accept loop, the task-dispatch loop, and one listener
per platform whose connection declares `listen`, all supervised siblings in a
single process. One thing to start, one thing to restart after a rebuild.
Listeners restart with backoff on disconnect and never take the gateway down
with them.

- `--cap N` — max concurrent boxes (default 3).
- `--addr HOST:PORT` — gateway listen address. By default the daemon binds
  loopback plus the docker bridge gateway (`127.0.0.1:7300` and, when docker
  is up, `172.17.0.1:7300`-equivalent) — humans and boxes can reach it,
  the LAN cannot. Pass `0.0.0.0:7300` to listen on every interface. The
  daemon records its binding in `state/gateway.json`; status probes, boxes,
  and `talk` follow it instead of assuming `:7300`.
- `--no-listen` — gateway + dispatch only, no channel listeners. The
  sanctioned way to boot-test without double-connecting a live bot.
- `--once` — fire due triggers, drain due tasks, and exit. Useful for cron
  driving and tests.

**`server validate`** (alias: `server deploy`) runs the same config loader the
daemon uses and prints every error. Config is read live from disk — there is
no deploy step, so validate is how you check an edit before the next read
picks it up.

**`server status`** reports daemon health: components, queue depth, pending
gates, and the compiled config. The gateway probe verifies deployment
identity via `/healthz` — another deployment's daemon on the same port is
reported as such, not as "up".

**`server approvals`** (alias: `server gates`) is the approval desk. `ls`
shows what's waiting; `show` prints the exact action that would execute
(identity and purpose gates render a current-vs-proposed diff; everything
else prints its payload); `approve` executes it idempotently; `deny` records
the refusal. Both accept an optional note. See
[actions-and-trust.md](actions-and-trust.md).

**`server runs`** is the run log. `ls` lists past sessions across every
channel (`--worker <channel>` scopes the listing to one); `show` prints one
session's transcript, journal, repo commits, and files; `context` prints the
exact compiled prompts the session saw (`--all` for every turn of a warm
session). "What did it see?" is always answerable — see
[context.md](context.md).

## `roster channel`

A channel is a room and the mind that serves it: its own history, purpose,
trust, store, memory, queue, journal, gates and knowledge. These commands are
also reachable as `roster server channel …`.

**`channel add <slug> <surface-id>`** declares a room this deployment serves,
under a name you pick, and scaffolds `config/channels/<slug>/channel.toml` —
the optional spec where that room narrows deployment policy for itself.

**`channel ls` / `channel show`** list every channel with where it lives, its
trust and its mode, and inspect one: its spec, the identity it speaks as,
queue, pending gates, budgets and current spend, knowledge repo.

**`channel trust` / `channel untrust`** set the security designation:
whether the room's participants may administer (approve gates, edit purpose)
and whether replies send without a gate. See [channels.md](channels.md).

**`channel set <slug> <key> <value>`** tunes a setting. `mode` takes `all`
(every message wakes the room) or `mention` (only a DM or @mention does).
Without a key and value it prints the keys, their allowed values, and what
this channel is set to.

**`channel link <name> <surface>…` / `channel unlink <surface>`** make several
surfaces one conversation, or remove one from it — shared history, purpose,
trust and store, 1:1 surfaces only ([channels.md](channels.md)).

**`channel run <slug> "<prompt>"`** runs one governed session in that room
now, bypassing the queue. `--ceiling M` caps wall-clock minutes (default 30).

**`channel task`** manages the room's durable queue:

- `add` files a task. `--proactive` marks it budget-gated at dispatch
  (owner-filed work always runs); `--ceiling M` caps wall-clock minutes
  (default 30).
- `relay` files an inbound message as a task with untrusted-content framing;
  `--from` records the sender label.
- `ls`, `show`, `requeue` — inspect and re-run; `ls <slug>` scopes the
  listing to one room.

See [work.md](work.md) for task states and dispatch.

**`channel actions <slug>`** shows per-action trust: what's granted, what's
earned, and the promotion rules in effect. (`channel trust` is the room's
security designation; this is the ladder an action climbs by being approved.)

**`channel knowledge <slug>`** prints the path of the room's bare knowledge
repository, creating it the first time you ask; from there, use ordinary git:

```bash
git -C "$(roster channel knowledge ops)" log --oneline
```

**`channel restore <slug>`** puts the room's store back to a snapshot —
`--list` shows what's available, `--from` picks one, and the newest is the
default. The pre-restore state is kept as a snapshot of its own, so another
restore undoes this one. See [store.md](store.md).

**`channel rm <slug>`** ends a channel. It refuses while live tasks or
pending gates exist, and refuses a conversation shared with other surfaces
(unlink them first); it asks for confirmation (`--yes` skips, and is required
when stdin is not a terminal). Then it drops the registry entry and the
settings — trust and mode revert to the defaults, untrusted and `mode=all` —
and *archives* the room's whole record under `data/trash/`: history, files,
store and snapshots, tasks, journal, gates, knowledge. Restore by moving the
directory back.

## `roster connection`

A connection is roster's relationship with an external service: an
identity (a secret in the vault) plus one or more uses — **capability**
(egress grant with injection and a sentinel env var), **channel** (a bot
that talks on a platform, started by `listen` on the connection file),
**model** (grants inject it into model-API calls). `catalog` lists the
presets grouped by use; `add` runs the whole choreography for any provider
(login → vault → per-use follow-through → validate; run it again to rotate
the secret); `ls` shows every connection with its derived use(s) and state
(active / ungranted / DISABLED); `rm` deletes the secret and reports every
surviving reference.

Bare `add` opens a guided session; any token API connects with `--host`;
`--declare` interviews for an unknown OAuth service and writes the
`providers.toml` entry. Multi-use providers take `--use`; multi-method
auth takes `--auth` (e.g. `connection add anthropic --auth api_key` instead
of the OAuth login). `--verify` makes one authenticated call against the
live service so a bad token fails at paste time, not later inside a run
(catalog services only — custom services print "skipped"). `grant` and
`revoke` move a connection's edge: name a channel to reach exactly that
room, or `--org` for the deployment-wide edge every channel inherits;
`--restrict DIM=IDS` scopes the edge to provider dimensions. See
[connections.md](connections.md).
