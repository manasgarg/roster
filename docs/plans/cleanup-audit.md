# Cleanup audit: what the worker→channel refactor left behind

Status: audit (2026-07-25), against branch `channel-is-the-mind`.
Companion to [one-identity-one-room.md](one-identity-one-room.md) — that plan
is the intended end state; this is the gap between it and the tree.

Three independent passes over the code, the live deployment, and the docs.
Ordered by blast radius. Items marked **FIXED** were closed as the audit
landed; everything else is open.

## Deployment-breaking

**A1 — No listener ever starts. FIXED.** `config.rs` pushed listener tuples
with an empty worker slot; `listen.rs` rejects an empty name and treats it as
a retryable setup error, so Discord and Slack backed off forever without ever
connecting. The listener's identity is the deployment now, so the worker slot
was removed rather than filled.

**A2 — Memory loses everything it knows on first write. FIXED.** Reads fell
back to `store/memory/memory.jsonl` (where the migration put them); writes
went to `channel-stores/<slug>/memory/`. The first note the model recorded
would have made the fallback stop firing and the room's accumulated memory
invisible. The two-layer store is collapsed: one store per channel, memory
inside it.

**A3 — Run context was written where nothing could read it. FIXED.**
`save_run_context` ran before `runlog::start` created the run directory, so
the context landed in a flat `state/runs/<run-id>/` stub while every later
read resolved the nested `state/runs/<slug>/<run-id>/`. Every dispatched task
then failed closed to `assume_interaction()` with **no participant markers**,
which silently reduced the push-time participant scan to mention-syntax only.
The clean-room boundary's enforcement point at land time was neutered.

## Security

**B1 — `$HOME/channel` is bind-mounted wholesale.** `data/channels/<slug>/`
is now the channel's entire footprint, so the read-only mount hands the box
its own `gates/pending/*.json`, task journal, canonical bare repos (bypassing
the curated `mnt/.origins/` view) and every store snapshot. The code's own
comment forty lines earlier says the journal's parent must never be bound.
The plan requires this mount to be composed per run from individual pieces,
the way `self/` already is.

**B2 — `config/workers/` is silently ignored.** Nothing reads
`workers/<name>/worker.toml` any more, and no error says so. A pre-refactor
deployment loses its grants, budgets, actions, trust rules and exposures with
zero diagnostics — the exact failure the plan called out as unacceptable.
Worse, `boxed.rs` still mounts `worker_dir(slug)` at `self/config`, so Docker
*recreates* root-owned directories inside the hand-edited config root.

**B3 — A channel spec cannot narrow anything.** Rule order is still
`[connection, org, channel]` and both the judge and the trust ladder are
first-match-wins, so an org rule always shadows a channel's. `channel add`
scaffolds a file advertising the opposite. The plan's flip to
`[connection, channel, org]` is not in — and needs a tighten-only check with
it, since first-match-wins lets a channel rule widen as easily as narrow.

**B4 — `[fleet] autoprovision` is enforced nowhere.** Parsed, validated, and
read by exactly one caller that prints a note. Every in-scope room the bot can
see still becomes a de-facto channel under its raw platform id — and such
rooms are dispatched but are not governed subjects, so they run under
`org/<raw-id>` where only deployment-wide rules apply and no channel spec can
reach them.

**B5 — The config cache never invalidates on a channel-spec edit.**
`fingerprint()` still stamps `config/workers/*/worker.toml` while `load()`
reads `config/channels/<slug>/channel.toml`. Policy edits go live only when
some other watched file changes.

## Correctness

**C1 — `file_update` is a silent no-op.** The model's one governed
self-edit writes `config/worker.toml`, which the loader no longer reads. The
check-and-set, the spec validation and the revert-on-invalid backstop all
still run; nothing they protect has any effect. `box/extensions/actions.ts`
teaches the model this file by name.

**C2 — `roster connection add discord|slack` fails after storing the
secret.** The wizard writes `[channels]` into `config/workers/<slug>/
worker.toml` — a path that no longer exists, for a key that is now a hard
config error. Nothing in the CLI writes `[listen]`, so the only way to
connect a bot is to hand-edit the connection file.

**C3 — Two safety properties silently lost with it.** `connection rm` no
longer scans channel specs, so it reports "nothing references it" while a
live spec still injects the credential; and `connection revoke` no longer
unbinds a listener, because the binding moved to `[listen]` and revoke never
looks there.

**C4 — `roster channel rm` aborts mid-teardown**, after archiving the record
and before printing the restore hint, because it renames the parent and then
tries to rename a child of it.

**C5 — `journal::run_workers()` walks `data/workers/`**, which holds no
journals now, so run→worker attribution recovery always comes back empty.

**C6 — No migration path exists.** `roster migrate home-room` was retired
after one use. Any other deployment on this build has no upgrade path, and
the preconditions the plan made mandatory (budget-ceiling check, no pending
gates, no claimed tasks) are not codified anywhere.

## Prose that ships to the model

Documentation with a compile step — the highest-leverage stale strings in the
repo, because they are in every system prompt.

- **The runtime policy still opens "You're a worker"** and teaches the
  two-layer store as doctrine ("what belongs to this room stays here, not in
  your global store"), plus a `$HOME` map naming `channel/store`.
- **`skills_seed/schedule/SKILL.md` documents the heartbeat as a safety
  net** — "it wakes you at least every N minutes… the next heartbeat recovers
  the plan". The model is being told a recovery mechanism exists that was
  deleted. This one actively licenses leaving work unfinished.
- `skills_seed/memory/SKILL.md` teaches `channel/store/memory/` and a
  "run with no origin conversation (a heartbeat…)" case.
- `skills_seed/self-improvement-workflow/SKILL.md` frontmatter — "use this
  during heartbeats" — rides the skill index in every prompt.
- `box/extensions/actions.ts` — `file_update`'s description and `set_tasks`'s
  "your heartbeat is host-owned".

## Docs

`cli.md`, `getting-started.md`, `memory.md`, `context.md`, `box.md`,
`connections.md`, `gateway.md`, `actions-and-trust.md`, `docs/README.md` and
the root `README.md` still describe the worker model. The sharpest:

- **`getting-started.md` tells the reader to set `heartbeat = "1h"`** — now a
  hard config error, so following the guide breaks the deployment.
- **`memory.md` says the store "travels with the worker, not the channel"**
  and calls cross-channel discretion conduct rather than a boundary — the
  exact claim `security.md` P1 was rewritten to repudiate.
- `cli.md` documents `roster worker …` throughout, plus three command
  families that do not exist in the grammar at all (`runs recall`,
  `worker memory …`, `task add --repo/--base`).
- `channel set memory-*` keys are documented in two places and rejected by
  the code.
- `box.md` still carries the `self/runs` cross-channel confession, which is
  now false in the pessimistic direction.

## Hygiene

- Nine `#[allow(dead_code)]` `channel_*` path functions in `paths.rs` are an
  unreachable duplicate of the live `worker_*` family. **Decide one naming,
  keep one layer** — carrying both is how a layout definition drifts.
- `paths.rs`'s module header, whose whole job is to define the layout in one
  place, documents the *old* layout.
- Names that mislead: `DueWorker`, `WorkerGuard`/`lock_worker`,
  `worker_names()`, `gate::worker_dirs`/`for_worker`, `RunSpec.worker`.
  `Gate.worker` needs a serde alias chain if renamed, or archived gates lose
  the subject the earned-trust ladder reads.
- Dead: `Recurring.system` (no producer since the heartbeat), 
  `migrate_legacy_queue` + `worker_queue_dir`, `workers_data_dir`,
  the whole `[channels]` machinery in `cli/connections.rs` and its five tests.
- Retired-command strings in live output: `roster init`'s next-steps block,
  `channel show`'s footer, task and runs hints, and `legacy_pointer`, which
  is a two-hop dead end pointing at `roster worker …`.
- `DEFAULT_BOX_IMAGE` still tracks `:latest`, and re-pull-on-restart is
  documented as a feature in three places. The `$HOME` map changed; publishing
  a new box breaks every older deployment on its next restart.
