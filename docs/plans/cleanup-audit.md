# Cleanup audit: what the worker→channel refactor left behind

Status: closed (2026-07-25), against branch `channel-is-the-mind`.
Companion to [one-identity-one-room.md](one-identity-one-room.md) — that plan
is the intended end state; this was the gap between it and the tree.

Three independent passes over the code, the live deployment, and the docs,
ordered by blast radius. Everything below is **FIXED** unless the section
says otherwise; the two open items are collected at the end.

## Deployment-breaking

**A1 — No listener ever starts.** `config.rs` pushed listener tuples with an
empty worker slot; `listen.rs` rejects an empty name and treats it as a
retryable setup error, so Discord and Slack backed off forever without ever
connecting. The listener's identity is the deployment, so the worker slot was
removed rather than filled.

**A2 — Memory loses everything it knows on first write.** Reads fell back to
`store/memory/memory.jsonl` (where the migration put them); writes went to
`channel-stores/<slug>/memory/`. The first note the model recorded would have
made the fallback stop firing and the room's accumulated memory invisible.
One store per channel, memory inside it.

**A3 — Run context was written where nothing could read it.**
`save_run_context` ran before `runlog::start` created the run directory, so
the context landed in a flat `state/runs/<run-id>/` stub while every later
read resolved the nested `state/runs/<slug>/<run-id>/`. Every dispatched task
then failed closed to `assume_interaction()` with **no participant markers**,
silently reducing the push-time participant scan to mention-syntax only.

## Security

**B1 — `$HOME/channel` was bind-mounted wholesale.** `data/channels/<slug>/`
is the channel's entire footprint, so the mount handed the box its own
`gates/pending/*.json`, task journal, canonical bare repos (bypassing the
curated `mnt/.origins/` view) and every store snapshot. Composed per run now,
from `messages.jsonl`, `purpose.md`, `meta.json` and `files/` only.

**B1b — A clean run could read the room's memory.** Found while fixing A2 and
caused by it: collapsing memory into the store put it behind a mount every run
gets read-write. A clean run holds a *writable* gated clone, so it would have
held both halves of the leak the clean-room boundary exists to prevent.
Masked with an empty directory on the same predicate that gates the channel
record — one evaluation, three consumers.

**B2 — `config/workers/` was silently ignored.** A pre-refactor deployment
lost its grants, budgets, actions, trust and exposures with zero diagnostics.
It is a fatal config error naming what to move where. Worse, `boxed.rs` was
mounting `worker_dir(slug)` at `self/config`, so Docker *recreated* root-owned
directories inside the hand-edited config root — two of them existed on the
live deployment. It binds `config/channels/<slug>/`, and only if it exists.

**B3 — A channel spec could not narrow anything.** Rule order was
`[connection, org, channel]` with first-match-wins, so an org rule always
shadowed a channel's while `channel add` scaffolded a file advertising the
opposite. Flipped to `[connection, channel, org]` — which makes the *opposite*
risk real, so narrowing is now checked rather than assumed:

| block | a channel may say | refused |
|---|---|---|
| `[[grant]]` | `verdict = "deny"` | `allow`, `tunnel` |
| `[[action]]` | one `org.toml` grants, at a trust level no looser | an ungranted action; a raised level |
| `[[trust]]` | `level = "gate"` | `auto`, `earned` |
| `[[budget.limit]]` | any limit (conjunctive — narrows by construction) | currencies, vars, meters |

**B4 — `[fleet] autoprovision` was enforced nowhere.** Parsed, validated, and
read by one caller that printed a note. It gates admission in
`links::admit()`: a room nobody named is not served, with one log line per
room pointing at `roster channel add`. Scope and channel-hood stay separate
questions.

**B5 — The config cache never invalidated on a channel-spec edit.**
`fingerprint()` stamped `config/workers/*/worker.toml` while `load()` read
`config/channels/`. It also never watched the registry, so adopting a channel
left the cache serving a channel set that no longer matched.

**B6 — A trusted participant could rewrite the deployment's identity.** Not in
the original audit; surfaced by documenting the authority table. `/approvals
approve` needs only *trusted*, and identity used to be per-worker — with one
identity per deployment, the same permission now rewrites who Roster is on
every surface. `/identity show` already required admin; approving a change to
it now does too.

## Correctness

**C1 — `file_update` was a silent no-op.** The model's one governed self-edit
wrote `config/worker.toml`, which the loader no longer reads. The
check-and-set, the spec validation and the revert-on-invalid backstop all ran;
nothing they protected had any effect. It writes `config/channel.toml`,
validated against the narrowing rules above before anything lands.

**C1b — The identity action was a silent no-op too.** Same class, not in the
original audit: `exec_identity` wrote `config/workers/<slug>/identity.md`,
which nothing reads, and its "no worker directory" guard would have failed the
gate outright on a migrated deployment. It writes `config/identity.md`.

**C2 — `roster connection add discord|slack` failed after storing the
secret.** The wizard wrote `[channels]` into a path that no longer exists, for
a key that is now a hard error, and nothing in the CLI wrote `listen` — so the
only way to connect a bot was to hand-edit. It scaffolds the connection file,
and the "one bot cannot serve two listeners" check inverts into "one
deployment is one bot per platform", refused before the write. A second bug
found by running it: the write had no `create_dir_all`, so connecting the bot
*first* on a fresh deployment died after storing the credential.

**C3 — Two safety properties lost with it.** `connection rm` reports the
listener again; `connection revoke` no longer silently unbinds a bot, because
the listener belongs to the deployment rather than to the edge being revoked.

**C4 — `roster channel rm` aborted mid-teardown**, renaming the record and
then trying to rename a nested channel store out from under it. One rename
takes the whole footprint. Verified on three real rooms.

**C5 — `journal::run_workers()` walked `data/workers/`**, so run→channel
attribution recovery always came back empty.

## Prose that ships to the model

- The runtime policy opened **"You're a worker"** and taught the two-layer
  store as doctrine, with a `$HOME` map naming `channel/store`. It also
  claimed `self/` holds the identity; no identity file is bound there.
- **`skills_seed/schedule/SKILL.md` documented the heartbeat as a safety
  net** — "the next heartbeat recovers the plan". The model was being told a
  deleted mechanism would catch it, which actively licensed leaving work
  unfinished. It now says nothing wakes a room on its own.
- `skills_seed/memory/SKILL.md`, `self-improvement-workflow/SKILL.md`
  frontmatter, and `box/extensions/actions.ts` (`file_update`'s path,
  `set_tasks`'s host-owned heartbeat).

## Docs

All eighteen files plus the README, rewritten against the source rather than
against each other, and the getting-started walkthrough executed end to end on
a scratch `ROSTER_ROOT` before being written down. The sharpest were
`getting-started.md` (told the reader to set `heartbeat`, which breaks the
deployment on the first `validate`), `memory.md` (the store "travels with the
worker" — the claim `security.md` P1 repudiates), `configuration.md` (rule
order backwards), and `cli.md` (three command families that never existed).

Six unverifiable claims were removed rather than reimagined, including a box
tool `propose_purpose_edit` that no extension registers.

## Hygiene

`paths.rs` carried two layouts — a live `worker_*` family and an unreachable
`channel_*` duplicate — plus a module header describing the pre-refactor tree.
One family, named for the entity. Dead with it: the legacy queue importer
(its path could only ever find nothing), `workers_data_dir`, the nested-store
snapshot/restore machinery, and the whole `[channels]` block in
`cli/connections.rs`.

Retired-command strings pointed at retired commands (`roster imp` →
`roster worker …` → `roster channel …`). Every target is now one the grammar
accepts. `--worker` is `--channel` (old spelling still parses), the WORKER
column is CHANNEL, and the Discord `/worker show|trust` pair became
`/status` and `/actions`.

## Still open

**The box image is unpinned.** `DEFAULT_BOX_IMAGE` tracks `:latest` and the
host re-pulls on every start, but this branch changes the `$HOME` map and the
box-side tool descriptions. Publishing a new box to `:latest` breaks every
older deployment on its next restart. The plan calls for cutting `0.4.0` and
pinning `:0.4` — a release decision, and pinning to a tag that does not exist
yet would break every deployment immediately.

**No migration command exists.** `roster migrate home-room` was retired after
its single use. Another deployment on this build gets a fatal config error
naming exactly what to move where, which is the honest minimum, but not an
automated path — and the preconditions the plan made mandatory (budget-ceiling
check, no pending gates, no claimed tasks) are not codified anywhere.
