# Repos: gated host repositories

A **host-repo connection** grants a git repository that lives on the host.
Like every capability, it is added to the roster first and then made
available deployment-wide or narrowed to named channels
([connections.md](connections.md)):

```toml
# connections/research-kb.toml
kind  = "host-repo"
path  = "/home/you/research-kb.git"   # a bare repository
write = "gated"                       # or "ro" (the default)

[grant.org]                           # or [grant.<channel-slug>]
```

A `ro` repo simply mounts read-only at `$HOME/mnt/<name>`. A **gated**
repo is the interesting one: every writable run works in a real clone on
its own branch and lands changes through a validated push; the host
verifies each push and advances `main` **fast-forward only**. A box can
never write a canonical ref, so history cannot be rewritten from inside a
box, and `git log main` is the audit trail — authored, commit by commit,
in the worker's own name.

**The knowledge repo.** Each channel's long-standing knowledge repository
(`data/channels/<slug>/knowledge/repo.git`) is simply a gated repo under an
implicit connection named `knowledge` — no connection file needed; a file
that names a `knowledge` host-repo connection for that channel takes over.
It is created on first use, not when the channel is added: a room that never
writes durable knowledge never gets a repo. Everything below applies to it
and to any other gated repo alike.

A knowledge repo belongs to one channel and mounts into that channel's runs
only. A repo shared between rooms is a deliberate operator act: one
host-repo connection, granted to each.

## How runs write a gated repo

Each run gets a **real clone** (`.git` included) at `$HOME/mnt/<name>`,
checked out on a branch named `run/<run-id>`, with the canonical repo
bind-mounted **read-only** at `$HOME/mnt/.origins/<name>` as `origin` —
live and fetchable, but a ref write from the box is a filesystem error.
`ROSTER_REPOS_JSON` in the box environment lists every checkout and its
mode. The worker commits as it goes and lands its branch with the
`repo_push` tool (naming the connection when several are writable):

1. The box tool bundles `origin/main..HEAD` (a git bundle is an inert
   pack — the host never runs git against box-written repository state,
   because a box-written `.git/config` is an execution vector) and
   proposes the `repo-push` action with the branch head.
2. The host receives the bundle into a quarantine clone, `fsck`s it, and
   validates the pushed range: regular non-executable files only, size
   limits, no secret-looking content, no conversation participants, and a
   deletion count against `max_deletions_ungated` — a bulk wipe waits for
   a human gate (`confirm_bulk_delete`), everything else lands unattended.
3. In the repo's serialized integration lane (one lane per repository, no
   matter how many channels push to it), `main` advances to the pushed
   head — fast-forward only, compare-and-swap on the old value.

If `main` moved first (another run landed), the push is refused with
`stale: main is now <sha>` — the worker runs `git fetch origin && git
rebase origin/main`, resolves any conflicts itself, and pushes again. All
divergence is resolved in the box, by the agent, with full context; the
host never merges content. The refusal arrives as the action result while
the run is alive to react — a push is never silently dropped.

**The backstop.** A run that ends with unpushed work — crash, ceiling,
or it simply forgot — has its worktree snapshotted host-side (by hashing
files, never by reading the box's `.git`) onto `refs/quarantine/run-<id>`
in that repo. The next run's briefing points at it; parked refs expire
after 14 days. Landing beats parking: exits never integrate, only pushes
do.

`roster server runs show <run>` displays each repo checkout's mode, base
commit, push state, and landed commit.

## Granting the push

`repo_push` is an ordinary [action](actions-and-trust.md): bind it in
`org.toml` and it flows through the same propose → trust → execute (or
gate) machinery as everything else. (`knowledge-push` remains a valid
grant name for the implicit knowledge repo; `repo-push` covers every
gated repo, with the connection named in the payload.)

```toml
[[action]]
name     = "repo-push"
executor = "knowledge"
trust    = "auto"            # routine pushes land unattended

[[trust]]
intent = "repo-push"
match  = { confirm_bulk_delete = "yes" }
level  = "gate"              # bulk deletions wait for a human
```

An over-limit deletion is refused with instructions to re-propose with
`confirm_bulk_delete = "yes"` — and that payload shape always gates, so the
speed bump cannot be talked around: an unconfirmed wipe is refused, a
confirmed one waits at the desk.

## The boundary: person-space never leaks into world-space

Gated repos and interaction memory have different governance for good
reason, and the leak is asymmetric: repo content read in a conversation
is harmless; conversation content pushed into a shared repo is a consent
bypass into a store that is deliberately hard to erase. No text filter
closes that — paraphrase defeats every scanner. So the boundary is an
information-flow property, enforced by provisioning:

**A gated repo may only be pushed by runs that never contained
person-data.**

This is the **clean-room rule**, and it is this connection kind's own
write contract — a predicate the host-repo path evaluates over a run's
**exposure**: what actually entered the run, declared by the host at the
run's birth and written into `run-context.json` beside the run record.
Roster's job is to keep that declaration true; what it means for repo
access is decided here.

Exposure has two values. A run is **clean** when no utterance, participant
identifier, room history or room memory reached it — sessions and relays
are never clean; recurring templates, `file_task` filings, operator filings
and `roster channel run` are. Everything else is **conversation**, which is
also the default: a field nobody set must never open the door, so a
producer that forgets to declare costs itself a read-only clone rather than
the guarantee. Under the declaration sits a structural floor — a run
carrying a participant id or a message id is exposed whatever it claims.

Two things are deliberately *not* evidence. The **channel** a run belongs
to says who owns it, not who was in it: a queued task belongs to a room
without anyone being present, and every run belongs to a channel, so
reading channel identity here would mark every run exposed and quietly
weld every gated repo shut. **Role** is authority, not exposure: an
operator's own `host-op` invocation from the CLI has a role and no
conversation whatsoever.

| Run | Gated-repo clones | Room record | Room memory |
|---|---|---|---|
| carried interaction content | read-only, push refused | mounted | readable (writable in a live session) |
| clean-room eligible | writable, push granted | absent | an empty directory |

The model never chooses its privilege; the host's declaration does, and
nothing a box can write carries it. The predicate is evaluated **once per
run** and feeds all three consumers — the gated-repo clones, the room-record
mount, and memory — so a clean run cannot hold both a writable clone and the
room's account of its people; its memory directory is masked empty rather
than merely unwritable. An unreadable or missing run context fails
closed as conversation. The enforcement point is the ref write — the push
refuses a run that carried interaction content — backed by the read-only
mount. Reading is fine: world→person is the safe direction.

Stated honestly: `self/runs/` mounts raw past transcripts into every run of
that channel, clean-room ones included, so within one room the mount-level
guarantee is narrower than the push guarantee. It reaches no further than
the room, though — `state/runs/<slug>/` holds one channel's record, and no
run sees another's. The participant scan still checks pushed files against
the current run's participants. (The [store](store.md) is deliberately
outside this system: it mounts read-write in every run of its channel, and
the discretion about what lands there is the worker's own.)

**The bridge.** A conversation that surfaces something worth durable
research files a task (`file_task`) instead of writing the repo. The filed
task belongs to the room but carries none of its content, so it runs
clean-room eligible with writable clones. That makes the task prompt the
entire residual leak surface — one paragraph per crossing, journaled and
scannable — instead of a wide border of bulk file writes.

**The scan.** The host knows exactly who was in the filing run, so it
checks `file_task` prompts from runs that carried interaction content
(and every changed file at push time) against those participants: their
ids, display names, mention syntax, email addresses. A hit is denied with
a legible reason — "names a conversation participant; that belongs in
memory" — and journaled. Stated honestly: paraphrase still passes the
scan. The scan polices the choke point; the hard guarantees are the
read-only clone and the refused push. The scan belongs to gated repos:
a channel granted none has nothing it protects, and the scan does not
engage.

The org-wide default is `write_from = "clean-room"` in `org.toml
[knowledge]`; `"any-run"` reverts to scan-only behavior for deployments
that accept the tradeoff. A gated connection may declare its **own**
contract in its connection file — `write_from = "any-run"` on a
permissive scratch repo coexists with a strict default (and the reverse) —
the connection's word beats the org default for that repo. Limits (file
size, repo size, the deletion gate) are in
[configuration.md](configuration.md); a channel's overlay can tighten
them but never loosen.

## Current limitations

- One limit set (`[knowledge]` file size, repo size, deletion gate)
  applies to every gated repo a channel touches — only the `write_from`
  contract is per-connection so far.
- Gated connections must point at a **bare** repository; config refuses a
  checkout (advancing a checked-out branch would desync its worktree).
- No owner command for redacting content that made it into `main`'s
  history — that's git surgery by hand today.
- No automatic remote mirror of gated repos — they live where their path
  says; a channel's knowledge repo sits in the data root, which is your
  backup set.
