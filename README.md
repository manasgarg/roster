# Roster

**A Control Plane for Digital Workers**

[![ci](https://github.com/manasgarg/roster/actions/workflows/ci.yml/badge.svg)](https://github.com/manasgarg/roster/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/digital-roster.svg)](https://crates.io/crates/digital-roster)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![rust](https://img.shields.io/badge/rust-2021-orange.svg)](https://www.rust-lang.org)
[![status](https://img.shields.io/badge/status-alpha-yellow.svg)](#status)

Roster runs an **AI colleague** that keeps working when you're not watching —
researching, tracking topics, drafting messages, doing code tasks. You talk to
it in your terminal, Discord, or Slack.

One deployment is one identity, speaking with the same voice everywhere. Each
room it works in is a **channel**: its own history, memory, tasks, and
knowledge, kept apart from every other room.

Every session runs in a container with no credentials and no route to the
internet, except through one gateway you control. Nothing is allowed by
default, every decision is logged, and anything with real consequences — an
email, a chat post, a pull request — waits for your approval until that kind
of action has earned trust.

## What you need

- **Rust** and **Docker**
- An **Anthropic or OpenAI account** — the deployment rents the model; you log
  in on first start

## Run it in the terminal

```bash
cargo install digital-roster
roster server start
```

The first start creates the config folders, pulls the container image sessions
run in, and walks you through the model login. Leave it running — this is the
daemon.

In a second terminal:

```bash
roster talk
```

Your shell is a room of its own, and that opens it — trusted like a DM, with
its own history and memory. Type `/help` inside the chat for admin commands.
A fresh install writes its identity to `~/.config/roster/identity.md`, where
it introduces itself as `elf`; edit that file to say who it actually is.

A few useful commands from the shell:

```bash
roster channel ls              # every room it keeps a mind for
roster server approvals ls     # actions waiting for your approval
roster server runs ls          # every session that has run
```

## Put it on Discord

Create a bot in the Discord developer portal, invite it to your server, and
copy its bot token. Then:

```bash
roster connection add discord
```

The wizard takes the token, stores it in the vault (it never enters the
container), and declares the listener on the bot's own connection file.
Restart `roster server start` and it connects and listens.

The bot sees every room it was invited to. On a fresh deployment, the first
message in a room automatically makes it a channel — a whole mind with a
store of its own. To give it a stable name before that first message:

```bash
roster channel add standup <channel-id>
```

Set `[fleet] autoprovision = false` in `org.toml` if every room should require
this explicit step.

Channels start untrusted — replies wait at the approval desk until you
promote one:

```bash
roster channel trust standup
```

A DM is trusted the moment it's served. Details in
[docs/channels.md](docs/channels.md).

## Status

Alpha, and honest about it: it runs every day, but it's young and the details
still move.

## Docs

Everything else lives in [docs/](docs/README.md): the architecture and
security model, connecting channels to services like GitHub, budgets, work and
scheduling, Slack, memory, and knowledge.

## Development

The repository pins Rust, Node, and `just` with [mise](https://mise.jdx.dev/):

```bash
mise install
just setup
just check
```

`just --list` shows the repository workflows. The TypeScript
`@manasgarg/research-workflow` workspace builds the `rwf` CLI; use
`just rwf-watch` while iterating on it.

## Credits

Roster builds on ideas proven elsewhere first:

- [OpenClaw](https://github.com/openclaw/openclaw) — showed what an
  always-on personal AI assistant living in your chat apps can be.
- [NanoClaw](https://github.com/nanocoai/nanoclaw) — agents in OS-enforced
  containers, with a core small enough to actually read.
- [OneCLI](https://github.com/onecli/onecli) — the credential-gateway
  pattern: agents carry placeholders, real keys are injected in transit.

## License

Apache 2.0. See [LICENSE](LICENSE).
