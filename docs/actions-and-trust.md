# Actions, gates, and trust

Anything a worker does with real consequences — sending an email, posting a
message, opening a pull request, editing what it is — is an **action**. A
worker never performs an action itself. It *proposes* one, and the trusted side
decides: execute it now, or hold it for a human. This page covers that whole
path: the proposal, the approval desk, and the trust ladder that lets a worker
earn its way out of asking.

The spine in one line: **the worker proposes; a human (or an earned trust rule)
disposes; the trusted side executes.**

## How a proposal travels

Inside the box, action tools don't act — they submit a typed envelope to the
gateway's internal action host:

```json
{
  "intent":    "email-send",
  "payload":   { "to": ["team@ourco.com"], "subject": "…", "body": "…" },
  "rationale": "weekly digest requested by the lead",
  "run_id":    "…",
  "task_id":   "…"
}
```

The `intent` is a name the admin declared in config; the payload is the
exact content that would go out. The gateway resolves *which channel* is
asking from the run's identity token on the connection — never from the
envelope — so a box cannot claim another room's identity or grant itself an
intent.

Then, in order:

1. **No matching grant** for that intent, in scope, means a refusal. Intents
   are granted deployment-wide with `[[action]]` blocks in `org.toml`; a
   channel's own spec may narrow one it was given, never conjure one
   ([configuration.md](configuration.md)). An ungranted intent doesn't gate,
   it fails.
2. **Trust is evaluated** for this channel, intent, and payload (below).
3. **`auto`** — the executor runs immediately, and the box gets the result
   in the same call, like any API.
4. **`gate`** — the payload is frozen into a durable gate, and the box gets
   `pending` back right away. A gated action never blocks the container:
   boxes are ephemeral and humans are slow, so the wait happens in the queue,
   not in a held-open process.

Every disposition — refused, auto-executed, gated, approved, denied, failed —
is appended to the permanent audit log.

## The approval desk

```bash
roster server approvals ls               # what's waiting
roster server approvals show g-8f3a      # the exact bytes that would go out
roster server approvals approve g-8f3a   # a human decides
roster server approvals deny g-8f3a "not this recipient"
```

A gate is a timestamped state machine:

```
pending → approved (by whom, when) → executing → executed (result) | failed
pending → denied (by whom, why)
```

The payload is frozen at propose time — the human approves exactly the bytes
that will be sent, and the worker cannot alter them afterward. `show` renders
what matters for review: identity and purpose gates show a current-vs-proposed
diff, everything else shows the exact payload that would run. Execution is
idempotent: `executed` is terminal, and a crash mid-execute resumes without
double-sending.

Gates can also be approved from chat: in a trusted Discord or Slack channel,
trusted participants act as the approval desk (see
[channels.md](channels.md)).

### The worker sees its own gate state

The box that filed a gate is usually gone before the human decides, so
visibility works across runs. Every actor appends to that channel's journal —
the box (what it proposed), the desk (approved or denied, by whom), the
executor (the result) — and each new run is briefed with open gates and
anything resolved since. During a run, `check_gates` re-reads the current
state and the journal is mounted read-only at `$HOME/self/journal/`. So the
worker never re-proposes what's already pending, and a continuation run knows
exactly what was approved and whether it finished.

This costs nothing in safety: the journal is a *view*. Enforcement reads
only the trusted-side gate store, which the box cannot write, so a
compromised box scribbling "approved" into its own journal moves nothing.

If a grant sets `wake_on_resolve`, resolving the gate files a continuation
task automatically — a fresh box picks up with the outcome in its briefing.

## The trust ladder

Trust is per **(channel, intent)** and starts at the bottom: absent any rule,
every action gates. Three levels exist:

- **`gate`** — the birth state. A human approves every one.
- **`auto`** — executes immediately. Granted explicitly by the admin, or
  earned.
- **`earned`** — automatic once the track record justifies it: after N
  approved-and-executed gates (default 5) with **zero denials**, the action
  runs as `auto`. A single denial revokes the privilege and it gates again.

Rules live in config and can be narrowed by payload:

```toml
[[trust]]
intent = "email-send"
match  = { to = "*@ourco.com" }   # internal recipients only
level  = "earned"
after  = 10
```

Payload predicates are globs, and every field must hold. A list field (like
`to`) matches only if *all* its entries match — one external recipient in an
otherwise-internal email is enough to fall back to a gate.

**The ladder is climbed one room at a time.** Gates are filed and resolved
inside the channel that proposed them, so the history the `earned` counter
reads is that room's alone. Twenty approved sends in `#ops` mean nothing in a
room opened this morning: it starts at `gate` like every room does, and earns
its own way out. Rules can still be written deployment-wide — an `org`-scoped
`[[trust]]` rule applies in every channel — but the track record it promotes
on is never shared.

A channel can never raise its own level. A channel spec may carry `[[trust]]`
rules, but only at `level = "gate"`, so the only self-edit available to a room
is a stricter one; promotion is derived from the gate history plus admin rules
in `org.toml`, both on the trusted side and neither reachable from a box.
`roster channel actions <channel>` shows the current state — what's granted,
what's earned, what would gate.

Two behaviors are hardwired, above any rule:

- **Identity edits always gate.** No trust rule can promote them: what the
  deployment *is* changes only with a human's approval. This closes the
  prompt-injection route to self-programming.
- **Channel sends and purpose edits auto-execute in trusted channels.** In a
  channel the admin has marked trusted, replies and purpose refinements flow
  without a gate — the channel's own participants could do these directly
  anyway. In untrusted channels they gate.

## The executors

Executors are trusted-side code holding real credentials the box never
sees. The admin binds intents to executors in config; the built-in set:

| Executor | What it does |
|---|---|
| `message-user` | Deliver a note on the run's own room — its surfaces, in link order — else the local inbox (`audit/messages.jsonl`). A run with no room reaches the lead's DM |
| `discord` | Post to a Discord channel with the bot token from the vault |
| `slack` | Post to a Slack channel with the bot token from the vault |
| `term` | Deliver a turn into a terminal channel's record, where `roster talk` reads it |
| `email` | Send via SMTP over TLS with the `smtp` vault credential |
| `identity` | Overwrite `config/identity.md`, the deployment's one identity (always human-gated) |
| `purpose` | Overwrite a channel's purpose file |
| `task` | Write the channel's own queue: `file_task` adds one, `set_tasks` swaps the whole partition ([work.md](work.md)) |
| `knowledge` | Land a run’s committed branch on a gated repo: validate the pushed range, fast-forward the repo's `main` ([repos.md](repos.md)) |
| `skills` | Land a run's committed skill edits on the channel's skills repo, refusing malformed frontmatter |
| `self` | Check-and-set write over `config/channel.toml`, this channel's narrowing spec |

And the box-side tools that propose through them: `message_user`,
`discord_send`, `slack_send`, `term_send`, `send_email`, `file_task`,
`set_tasks`, `file_update`, `repo_push`, and `skill_push`, plus `check_gates`
to read back what they filed. Task runs also carry
`task_complete`/`task_fail` — not granted actions but part of the task
protocol: the worker's outcome report, recorded as evidence for the
host's attestation (see [work.md](work.md)).

`file_update` is the one write a room has over its own governance. It edits
`config/channel.toml` and nothing else: send the sha256 of the bytes you read
plus the full replacement, and a hash that no longer matches means someone
changed the file first. The candidate is validated before it lands — a
widening edit is refused outright — and if the written file breaks the wider
config it is reverted and the edit rejected. That validation is why the write
needs no gate: a channel spec can only narrow. The identity file is not
editable this way (it has the hard-gated `identity` action) and neither is the
schedule (`set_tasks` owns it).

Because the box holds no write credential and has no egress grant to any
write host, it *cannot* perform these actions — only propose them. A fully
compromised box yields, at worst, spurious proposals, every one held at the
desk.
