# Configuration reference

All configuration is hand-edited TOML under the config root
(`~/.config/roster`), read **live**: edits take effect on the next read,
there is no deploy step, and `roster server validate` runs the exact
loader the daemon uses and prints every error, not just the first. Broken
config fails closed — the gateway denies, dispatch pauses, `server start`
refuses to boot.

The files:

```
org.toml                      deployment-wide policy: grants, actions, trust,
                              budgets, knowledge/context policy, [fleet]
identity.md                   who this deployment is (prose, not config) —
                              one file, speaking on every surface
connections/<name>.toml       one service capability (usually wizard-written);
                              `listen` here binds that platform's bot
channels/<slug>/channel.toml  optional: one channel's narrowing overlay
providers.toml                optional overlay on the built-in provider registry
```

There is exactly one identity. A second persona is a second deployment under
its own `ROSTER_ROOT`, sharing no config, vault, data or process with this
one — not a second file here.

One rule to know: `scope` is never hand-written. The loader tags everything
in `org.toml` as deployment-wide (`org`) and everything in a channel's spec
as that channel's (`org/<slug>`), and rules, budgets, and trust all match
subjects by ancestry.

Config that grants nothing is safe by default: no grants means no egress,
no actions means no proposals, no limits means no caps (the default-deny
judge is the security floor; budgets are an opt-in ceiling). A newly written
starter config is usable rather than empty: it explicitly declares the
built-in actions listed below. Removing any declaration restores the
fail-closed behavior for that intent.

## org.toml

### `[engine]`

| key | default | meaning |
|---|---|---|
| `image` | `ghcr.io/manasgarg/roster-box:latest` | The box image workers run in. The server pulls it at start (re-pulled on every restart, so `:latest` stays current). Point it at a locally built tag (e.g. `roster-box`) to run your own build — a bare tag with no registry component is never pulled, only expected to exist. |
| `dir` | unset | Dev override: mount this checkout read-only over the engine baked into the box image. Unset is the normal, production posture. |

### `[fleet]` — deployment-wide settings

| key | default | meaning |
|---|---|---|
| `autoprovision` | `true` in a fresh deployment; `false` if omitted | May a listener mint a channel for a room nobody configured, on its first message there? |

`roster init` writes this as `true`, so a fresh deployment serves a room on
its first message. Each such room is a whole mind with a store, a task
partition, and a snapshot rotation. Set it to `false` to require explicit
admission; messages from unnamed rooms are then ignored, with one log line per
room naming the command that would serve it:

```bash
roster channel add ops 1451951375079
```

The parser still treats an omitted value as `false`. This preserves the
admission policy of deployments created before the setting was included in
the starter config.
`roster channel ls` prints the current setting under the listing.

### `[[grant]]` — egress rules

Ordered; first match wins; no match denies. See [gateway.md](gateway.md)
for the full match vocabulary and semantics.

```toml
[[grant]]
name    = "model-api"
match   = { host = ["chatgpt.com", "api.anthropic.com"], port = 443 }
verdict = "allow"                      # allow | deny | tunnel
inject  = { credential = "openai-codex" }
```

| key | required | meaning |
|---|---|---|
| `name` | yes | The rule's name — budgets, trust, and audit lines bind to it |
| `match` | no (default: match everything) | Nested table: `protocol`, `host`, `port`, `method`, `pathPrefix`, `headerContains`, `maxBodySize`, `mcp = { method, tool }`; scalars or arrays |
| `verdict` | yes | `allow`, `deny`, or `tunnel` |
| `inject` | no | `{ credential = "<vault name>", provider?, headers? }` — swap the box's sentinel for the real credential in transit |

### `[[action]]` — what the worker may propose

```toml
[[action]]
name     = "email-send"
executor = "email"
trust    = "gate"            # default; "auto" skips the desk
wake_on_resolve = true       # file a continuation task when the gate resolves
```

Executors: `message-user`, `email`, `identity`, `purpose`,
`discord`, `slack`, `task`, `term`, `knowledge`, `skills`, `self`. An intent
with no grant is refused, not gated. See
[actions-and-trust.md](actions-and-trust.md). (Memory has no executor: the
worker writes the room's `store/memory/` directly — [memory.md](memory.md).)

`roster init` declares these standard intents:

| intent | starter trust | reason |
|---|---|---|
| `discord-send`, `slack-send` | `gate` | trusted-room replies are promoted to automatic by the gateway; untrusted-room sends remain reviewable |
| `email-send` | `gate`, wake on resolution | an external recipient is consequential |
| `purpose-edit` | `gate` | promoted only for a trusted channel |
| `message-user`, `file-task`, `set-tasks`, `term-send` | `auto` | bounded delivery or writes to the channel's own task/terminal state |
| `file-update` | `auto` | compare-and-set validation permits narrowing only |
| `skill-push` | `auto` | validated landing into the channel's own skills repository |
| `repo-push` | `auto` | validated fast-forward landing; `confirm_bulk_delete = "yes"` is overridden to `gate` |

These defaults grant an intent, not a credential or network route. Email and
platform sends still fail closed until the corresponding connection exists.
Existing `org.toml` files are never rewritten by `roster init`.

### `[[trust]]` — the ladder

```toml
[[trust]]
intent = "email-send"
match  = { to = "*@ourco.com" }   # glob predicates over the payload
level  = "earned"                 # auto | gate | earned
after  = 10                       # earned: auto after N clean approvals
```

First matching rule decides. Every `match` field must hold, and a list
payload field matches only if *every* element does. `earned` promotes to
auto after `after` (default 5) executed gates with zero denials — one
denial revokes it. No rule → the action grant's own `trust` default.

### `[budget]` — currencies, meters, limits

```toml
[budget]
currencies = ["usd", "model_calls"]
vars       = { price = { model_call = 0.05 } }

[[budget.meter]]
match = 'decision.rule == "model-api"'
spend = { model_calls = "1", usd = "vars.price.model_call" }

[[budget.limit]]
currency = "usd"
window   = "day"          # minute | hour | day | month
max      = 20.0
```

Meters are CEL over `request`, `decision`, `subject`, `vars`. Limits at org
scope cap the whole deployment; a channel narrows itself with limits in its
own spec, and every limit whose scope is an ancestor of the subject applies —
the tightest one binds. Details and enforcement semantics in
[gateway.md](gateway.md).

### `[[expose]]` — sentinel env vars

```toml
[[expose]]
credential = "github"     # must exist in the vault (fail-closed)
env        = "GH_TOKEN"   # set in the box, to the sentinel value
```

Gives box tools an env var that *looks* authenticated; the gateway injects
the real value only where a grant's injection applies. Reserved names
(`HOME`, the proxy/CA variables, anything starting `ROSTER_`) are
rejected, as are overlapping-scope duplicates. Connections write these for
you — hand-written exposes are for credentials outside the connection
model.

### `[context]` — prompt budgets (characters)

| key | default |
|---|---|
| `max_injected_chars` | 48000 |
| `identity_max_chars` | 12000 |
| `purpose_max_chars` | 8000 |
| `briefing_max_chars` | 4000 |
| `task_max_chars` | 24000 |
| `history_max_messages` | 25 |
| `history_max_chars` | 6000 |

Mandatory blocks fail rather than truncate; see [context.md](context.md).
`history_*` bound the recent-channel-history block a fresh session's first
turn carries (newest kept, oldest dropped; `0` disables it) — history
truncates rather than fails, since the full record stays readable at
`$HOME/channel`.

### `[memory]` — recall bounds

| key | default | meaning |
|---|---|---|
| `enabled` | `true` | compile the memory block at all |
| `recall_max_notes` | 20 | active notes recalled per run (pinned first, then newest) |
| `recall_char_budget` | 6000 | rendered block cap; oldest unpinned drop first |

Recall is a bounded window into the room's own
`store/memory/memory.jsonl` ([memory.md](memory.md)) — the worker
writes and curates the file in that room's interactive runs; the host only
reads it into each run's input. A run that carries no conversation recalls
nothing. Channel overlays allowed, like `[context]`.

### `[knowledge]`

| key | default | meaning |
|---|---|---|
| `enabled` | `true` | |
| `write_from` | `"clean-room"` | the default write contract for gated repos — `"clean-room"`: only runs without person-data may write; `"any-run"`: scan-only. A `write_from` in a gated connection file beats this default for that repo ([repos.md](repos.md)) |
| `max_file_chars` | 200000 | per-file cap |
| `max_repo_bytes` | 1000000000 | repo size cap |
| `max_deletions_ungated` | 20 | a `repo_push` deleting more files than this waits for a human gate |

### `[store]`

| key | default | meaning |
|---|---|---|
| `snapshots` | 14 | rotating store snapshots kept per channel (0 disables — the store is then unrecoverable after a bad run) |

## identity.md

Owner-authored prose defining who this deployment is — one file, composed
into every run in every channel, editable by admins. Worker-proposed edits
always gate, with no promotion path
([actions-and-trust.md](actions-and-trust.md)). There is no per-channel
identity: a channel shapes what the worker *does* there (its purpose), never
who it is.

## channels/\<slug\>/channel.toml

Optional, and only ever **narrowing**. A channel with no directory here runs
on deployment policy, which is the normal case; `roster channel add`
scaffolds an empty one.

```toml
slug = "ops"                 # must equal the folder name

[[budget.limit]]             # this channel's own cap (limits only;
currency = "model_calls"     # currencies, vars, and meters are org-level)
window   = "hour"
max      = 60
```

A channel's spec may also carry its own `[[grant]]`, `[[action]]`,
`[[trust]]`, `[[expose]]`, and `[context]`/`[memory]`/`[knowledge]`
overlays.

**Narrowing is enforced, not conventional.** Grants, actions and trust
compile into one ordered list — connection rules, then this channel's, then
the deployment's — and the judge, the action lookup and the trust ladder each
take the first match, so a channel's rule is always reached before
`org.toml`'s. That order is exactly why the loader constrains what a channel
may write:

| block | what a channel may say | refused |
|---|---|---|
| `[[grant]]` | `verdict = "deny"` | `allow` and `tunnel` — egress is granted deployment-wide |
| `[[action]]` | an action `org.toml` already grants, at a trust level no looser (`auto` > `earned` > `gate`) | an action the deployment withheld; a trust level above the deployment's |
| `[[trust]]` | `level = "gate"` | `auto`, `earned` |
| `[[budget.limit]]` | any limit — every applicable one binds, so a channel cap narrows by construction | currencies, vars and meters, which are deployment-level |

A spec that would widen is a config error naming the channel and the rule, so
it never loads at all. The `[context]` and `[memory]` overlays merge over the
deployment's defaults; the `[knowledge]` overlay may only disable features and
reduce limits — it cannot re-enable, raise, or relax what `org.toml` set.

This is the one config file a room may write for itself: `file_update` is a
check-and-set edit validated against exactly these rules before it lands, and
reverted if the result breaks the wider config
([actions-and-trust.md](actions-and-trust.md)).

`heartbeat`, `[[trigger]]` and `[channels]` are hard errors here — the first
two because the pulse is the dispatch loop's own host-side tick and periodic
work is an ordinary recurring template in the channel's schedule
([work.md](work.md)), the third because a bot binds to its connection.

## connections/\<name\>.toml

Usually written by `roster connection add`; hand-editable after. The file
stem is the vault credential name.

| key | required | meaning |
|---|---|---|
| `provider` | yes | registry entry (login flow + inject template), or any name if inline inject is given |
| `[grant.<slug>]` | no | availability edge, one per channel (`[grant.org]` = deployment-wide); its keys scope the edge to provider dimensions. None = connected, granted to no one. Legacy `workers = […]` / `scope = "org"` + `[restrict]` still parse as identical edges |
| `listen` | no | `listen = true` (or a `[listen]` table) starts this platform's listener at `server start`, using this file's credential. One deployment is one bot per platform: two connections declaring a listener for the same platform is a config error |
| `hosts` | yes | allowed hostnames |
| `methods` | no (default `["*"]` — all) | allowed HTTP methods; list verbs (e.g. `["GET"]`) to narrow the grant |
| `env` | yes | the sentinel env var the box sees |
| `inject_header` / `inject_value` | together | custom injection, e.g. `"private-token"` / `"{token}"` |

A connection whose secret is missing from the vault is **disabled** — grant
and exposure omitted, loud warning in `validate` and `connection ls` — not
a fatal config error. See [connections.md](connections.md).

## providers.toml

The binary ships a provider registry: `openai-codex` and `anthropic`
(OAuth model providers), `github`, `gitlab`, `notion`, `linear` (token
capabilities), `slack` (channel *and* capability from one login), and
`discord`, `smtp` (host-side channel/email infrastructure). An entry's
supported uses come from its `use` array when present and are inferred
otherwise (a `connection` block → capability; channel auth kinds →
channel; else model). An optional `brief` string is surfaced to workers in
their run context's connections brief — the place to say how the service
is meant to be used (see [context.md](context.md)); `hidden = true` keeps an entry compiling without
showing it in the catalog. `providers.toml` overlays the registry — one
top-level table per provider, each entry **replacing** that provider's
default wholesale (`roster connection add --declare` writes these for
you):

```toml
[acme]
auth = "api_key"
inject = [{ header = "authorization", value = "Bearer {key}" }]
connection = { hosts = ["api.acme.com"], env = "ACME_TOKEN" }
```

## Environment variables

| variable | meaning |
|---|---|
| `ROSTER_ROOT` | self-contained mode: everything under `$ROSTER_ROOT/{config,data,state}` — tests, scratch deployments, side-by-side instances |
| `XDG_CONFIG_HOME` / `XDG_DATA_HOME` / `XDG_STATE_HOME` | standard XDG overrides for the three roots |
| `ROSTER_VAULT_DIR`, `ROSTER_CA_DIR` | relocate the vault or CA individually |
| `ROSTER_EMAIL_SINK` | testing: write outbound email to `state/outbox/` instead of SMTP |
