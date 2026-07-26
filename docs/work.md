# Work: the task management system

All work is a **task** in some channel's partition of the task management
system (TMS) — one document per channel
(`data/channels/<slug>/tasks/tasks.json`) holding pending tasks and recurring
templates, plus an append-only journal of everything finished. Every task
belongs to a room, because every mind is a room. The dispatch loop inside
`roster server start` is a dumb executor over it: each tick it asks the TMS
who is due and runs one governed box per claimable task. Nothing works
inline, and the TMS is the only path into a container. (Chat conversations
take a warm shortcut — see [channels.md](channels.md) — but everything else
is a task.)

**The tick is the pulse.** There is no scheduled wake-up run: the dispatch
loop's own timer is host-side, costs no box and no tokens, and a channel that
wants periodic work says so with an ordinary recurring template it can see in
`self/schedule.json`. One mind per room is only affordable because the pulse
does not multiply with the rooms.

## How work arrives

- **You file it**: `roster channel task add ops "…"`. Owner-standing work
  always runs, budget or no budget.
- **A recurring template fires.** Templates live in the partition itself
  (5-field cron or an interval, host-local time, optional window) and spawn
  ordinary pending tasks. Every template belongs to the room whose partition
  holds it — the worker creates and retires its own via `set_tasks`; cursors
  persist, so a restart neither double-fires nor
  silently skips. This is how a room gets a cadence — a morning sweep of its
  queue, a weekly digest — and each room chooses its own, or none.
- **A message arrives.** Chat listeners file relay tasks framed as untrusted
  content — the message directs attention; it never commands (see
  [channels.md](channels.md)). `roster channel task relay` does the same by
  hand.
- **The worker files it.** The `file_task` action adds one task (optionally
  scheduled with `at`); the `set_tasks` action reshapes the whole partition
  — reorder, reschedule, chain with `depends_on`, cancel, recur. Standing
  follows the room: filed at a trusted operator's ask → owner (always
  runs); autonomous or untrusted-context filings → proactive, paced by
  budget. A `file_task` during a conversation posts its own receipt to the
  channel — the task id and the prompt, or the gate id when the filing is held
  for approval. The host emits it, not the room, so the receipt's presence is
  evidence the task exists rather than a claim that it does.
- **A gate resolves.** If the action's grant sets `wake_on_resolve`,
  resolution files a continuation task, and the next run starts briefed with
  the outcome.

`roster channel run` is the one exception: a governed session right now,
bypassing the TMS, for ad-hoc work and testing. Same box, same gateway,
same rules.

## Task lifecycle

```
pending → claimed → completed | failed | needs-review → journal
```

- Eligibility is derived, never stored: a pending task is claimable once
  its `scheduled_at` (if any) has passed and everything in `depends_on`
  completed. A dependency that failed or was canceled blocks its
  dependents until someone curates the list.
- **`needs-review`** — the box finished but left a gate pending; when the
  last gate resolves, the task completes.
- Over-budget proactive work is simply **late**: it stays claimable and
  runs when the window clears — there is no parked state.
- **`roster channel task requeue`** puts a claimed (dead-box) or
  needs-review task back to `pending`. A completed, failed, or canceled
  task lives in the journal; requeueing it re-files the same task as
  `pending` — the natural retry after fixing what broke it (a missing
  credential, a bad repo path).
- Every state change is host-attested — the worker never marks its own
  work done. It does *report*: a task run ends with `task_complete`, or
  `task_fail` and the reason. The report is evidence, not the verdict:
  a crash, a nonzero exit, or the ceiling is failure no matter what was
  claimed, and a run that ends silently after refused gateway calls (a
  spent budget, a revoked credential, a denied host) is attested failed
  with that evidence — a blocked worker's no-op never shows up as
  "completed".

Dispatch polls every couple of seconds and runs up to `--cap` boxes at once
(default 3). On startup it reclaims honestly: `claimed` tasks whose
container actually died go back to pending; a task whose box is still running
is adopted — the loop waits for it and attests the outcome.
Restarting the daemon mid-flight loses nothing. With no model credential in
reach (the vault, a host pi login, or `ANTHROPIC_API_KEY`), dispatch holds —
tasks stay `pending` instead of failing on arrival — and resumes on its own
once a credential appears.

Every run has a wall-clock ceiling — the container is killed when it
expires. Defaults: 30 minutes for filed tasks and ad-hoc runs, 20 for
recurring templates, 15 for relays; override per task with `--ceiling`.

## The worker's own view

Every run mounts its channel's partition read-only at
`$HOME/self/schedule.json` (`$ROSTER_TASKS_FILE`) — a live view the host
rewrites on every change. The worker reads it freely; writes go through
`set_tasks` with optimistic concurrency (send back the `version` you read; on
conflict re-read and retry). It sees one room's schedule, never the
deployment's.

## Code tasks

Code work rides the same connections as everything else — no special task
kind. A repo on a gateway-reachable remote with a push grant: the worker
clones into `workspace/`, edits, and pushes a branch through the gateway
(keep `main` protected so review stays the merge gate). A repo on this
host: grant it as a gated host-repo connection and changes land through
the validated `repo_push` action ([repos.md](repos.md)) — the box never
holds a push credential either way.

## Reorganization tasks

```bash
roster channel task add ops "reorganize the knowledge repo around topics"
```

Restructuring knowledge is an ordinary task: every clean run gets its
own branch of the knowledge repo and full agency over the layout; pushes
land serialized, fast-forward only. See [repos.md](repos.md).

## Runs: the permanent record

Every session — queued, ad-hoc, or chat — is a **run** with a durable
record. Run ids are timestamps with a random suffix
(`2026-07-10-21-51-17-a3b3c1d2`); any unique prefix works in commands.

```bash
roster server runs ls --worker ops
roster server runs show 2026-07-10       # transcript, journal, knowledge
                                          # commits, files, how it ended
roster server runs context <run>         # the exact compiled prompts
```

Records live per channel, under `state/runs/<slug>/`, and every run mounts
its own channel's complete history read-only at `$HOME/self/runs/` —
transcripts, compiled prompts, outcomes, raw. "What did I do last week" is a
question the worker can answer itself, about this room and no other.

A run record answers how the session ended (`exit`, `ceiling`, `signal`,
`error`, `idle`), what exposure it was born with, its knowledge access and
what commit it pushed, and what it proposed. The channel's journal
threads the story across runs: what the box did, what was gated, who decided,
what the executor reported. Nothing here is model-written; it's all computed
from what actually happened.
