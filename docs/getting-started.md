# Getting started

This walks a fresh machine to a working deployment: the daemon running, an
identity written, a first conversation in your terminal, a task executed
through the gateway, and a service connected. The short version lives in the
top-level README; this is the same path with the reasoning attached.

## Prerequisites

- **Rust** (to install the binary) and **Docker** (sessions run in containers).
- A model account: Roster drives pi, whose providers are OpenAI
  (openai-codex) or Anthropic.

## Install

```bash
cargo install digital-roster         # installs the `roster` binary
```

That's the whole install. The container image sessions run in
(`ghcr.io/manasgarg/roster-box`) bakes in the agent engine and the
toolbelt; `roster server start` pulls it automatically and re-pulls on
every restart, so it stays current on its own. (To iterate on the image
itself, build it from a checkout and point `[engine] image` in `org.toml`
at your tag — see [box.md](box.md).)

## Initialize the deployment

```bash
roster init
```

Creates the three roots — config (`~/.config/roster`), data
(`~/.local/share/roster`), state (`~/.local/state/roster`) — a starter
`org.toml`, and the deployment's `identity.md`. Idempotent; it never
overwrites anything. See [layout.md](layout.md) for what lives where, and
consider `git init ~/.config/roster` — your governance config deserves a
history.

## Give the gateway a model credential

The box never holds a real key, so the gateway must be able to authenticate
model calls in transit. Two pieces:

```bash
roster connection add openai-codex     # or: anthropic
```

runs the provider's login flow, stores the credential in the vault, and
scaffolds the model grant — a short connection file
(`connections/openai-codex.toml`) that compiles into an allow-and-inject
rule for the provider's model hosts, org-wide. Edit or delete that file to
change access; a hand-written `[[grant]]` in `org.toml` that injects the
credential takes its place. (`roster server start` offers the login on its
own when the vault holds no LLM credential: it can import an existing pi
login — always asking first, never silently — or run the login inline.
Import-and-own: after an import, roster's gateway owns the token refresh,
and pi simply re-logs-in the next time it needs to.)

That model grant is the *only network egress* the deployment has so far —
everything else is still default-deny. The starter config does declare the
built-in governed actions (chat replies, tasks, local config updates, email,
and repository/skill landings); declaring one only lets the worker propose
it. External actions start gated, and their executor still needs its own
connection.

## Write the identity

```bash
$EDITOR ~/.config/roster/identity.md
```

A deployment is exactly one identity, and `identity.md` is where it lives —
who this is, its job, its standing rules. It answers with that voice
wherever the deployment speaks: your terminal, Discord, Slack. Identity
shapes behavior; it can never grant capability (that's what grants,
actions, and trust are for). A second persona is a second deployment — its
own `ROSTER_ROOT`, its own service, sharing nothing.

## Validate, start, talk

```bash
roster server validate    # parse + check all config, print every error
roster server start &     # the one daemon: gateway + dispatch + listeners

roster talk               # your terminal is a room; this opens it
roster server runs ls     # everything that has run
roster server runs show <run>      # what it did, saw, proposed, cost
```

`roster talk` takes no argument. There is one identity, so the only
question is which room, and your shell is a room of its own — trusted like
a DM, with its own history, purpose, store, and memory. Type `/help` inside
the conversation for the admin commands.

Config is read live — edit, `validate`, and the next read picks it up. Only
a binary upgrade needs a restart.

For an always-on deployment, run the daemon as a systemd user service
instead of a shell job — it survives logouts and comes back after a crash:

```ini
# ~/.config/systemd/user/roster-server.service
[Unit]
Description=roster server — gateway, task dispatch, channel listeners
After=network-online.target

[Service]
ExecStart=%h/.cargo/bin/roster server start
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
```

```bash
systemctl --user daemon-reload
systemctl --user enable --now roster-server
loginctl enable-linger $USER      # keep it running when you log out
journalctl --user -u roster-server -f
```

## Put it in a chat

Two steps: connect the bot, then name the rooms it serves.

```bash
roster connection add discord       # or: slack
```

The wizard takes the bot token, stores it in the vault (it never enters the
container), and declares the listener on the bot's own connection file:

```toml
# connections/discord.toml
provider = "discord"
listen = true
```

One deployment is one bot per platform, so a second connection declaring
the same platform is a config error. Restart `server start` to bring the
listener up.

A listener sees every room the bot was invited to, but seeing a room and
serving it are separate questions — a channel is a whole mind, with its own
store, memory, knowledge, and skills. Fresh deployments serve a room and mint
its channel automatically when its first message arrives.

To choose a stable name before that first message, or when autoprovisioning
has been disabled, add it explicitly:

```bash
roster channel add standup 1234567890123456789
roster channel ls
```

`roster init` writes `[fleet] autoprovision = true` in `org.toml`. Set it to
`false` if rooms should be ignored until an operator names them with
`roster channel add`.

Channels start untrusted (replies gate); `roster channel trust <id>`
promotes one, and a DM is trusted the moment it's served. See
[channels.md](channels.md).

## Give it work

```bash
roster channel run standup "find three recent papers on X and summarize them"
roster channel task add standup "check the release notes and post a summary"
roster channel task ls
```

`run` takes a governed session in that room right now, bypassing the queue.
`task add` files durable work for the dispatcher to pick up — it survives
restarts, and `roster channel task show <id>` follows it. See
[work.md](work.md).

## Govern its actions

The starter `org.toml` declares Roster's built-in actions. Bounded local
operations such as filing a task are automatic; communication outside the
room starts gated. To add a custom intent, or restore one you deliberately
removed, declare it with an action block:

```toml
[[action]]
name     = "email-send"
executor = "email"
```

Gated proposals wait at the approval desk:

```bash
roster server approvals ls
roster server approvals show g-8f3a     # the exact bytes that would go out
roster server approvals approve g-8f3a
```

As a channel builds a track record you can let routine things through
automatically — see [actions-and-trust.md](actions-and-trust.md).

## Connect a service

```bash
roster connection add github --worker standup   # log in once; that's the setup
# or any token-authenticated API:
roster connection add acme --host api.acme.com --worker standup
```

One command produces the whole chain: credential in the vault, egress grant
with injection, sentinel env var in the box. Only the channels you grant it
to can reach it — `roster connection grant` and `revoke` change that later.
Every method is allowed by default; `--method GET`, or editing `methods` in
the connection file, narrows it. See [connections.md](connections.md).

## Give it standing work

Tell the room what you want kept up ("sweep the feeds; keep the digest
current") — in the conversation, or as its purpose with `/purpose set` —
and it schedules the work itself. Each channel owns a plan of pending tasks
and recurring templates; it reshapes that plan through its own tools, and
a recurring template's `schedule` is 5-field cron in the host's local time
(`0 9 * * 1-5`) or an interval (`every 30m`):

```bash
roster channel task ls    # queued tasks, recurring templates, recent outcomes
```

Nothing wakes a room on its own — it runs when someone speaks to it, or
when something in its own plan comes due. Its self-initiated work is
proactive and budget-gated; work you file always runs. Add budgets in
`org.toml` before you add many rooms — [gateway.md](gateway.md) has the
model.

## Where to go next

[architecture.md](architecture.md) for the big picture,
[security.md](security.md) for what the lockdown actually guarantees, and
[configuration.md](configuration.md) for every key you can set.
