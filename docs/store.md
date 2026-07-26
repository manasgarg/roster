# The store

Every channel has one durable directory: `data/channels/<slug>/store/`,
bind-mounted read-write at `$HOME/store` in **every** run that channel owns
— chat session, queued task, CLI run alike. It is that room's own space: no
review gate, and beyond two names the host reads (`memory/`, below, and
`prompt.md`, the worker's own standing notes) no reserved layout and no
filename rules. Notes, records, working files, project directories, whole
git repositories — the worker organizes it the way it wants to find things
again, and the briefing tells it so. Linked surfaces are one channel, so
they share one store by construction.

No other channel can reach it. The store is not scoped by a rule the model
is asked to observe; it is simply the only store bind-mounted into that
container, which is what makes the channel a real confidentiality boundary
(P1 in [security.md](security.md)).

The store is an ordinary [connection](connections.md) under the hood — an
auto-provisioned rw host-dir grant — which is why it appears in
`roster connection ls` alongside everything else.

## The room's memory

A conversation's memory of its people lives inside its own store, at
`$HOME/store/memory/memory.jsonl` — nowhere another room can read. The
practice belongs to the worker: it consults that file when someone rings
familiar and records what deserves keeping; the host only reads a bounded
window of it into each run's input ([memory.md](memory.md)).

Writing it is the room's privilege. The memory directory is read-write in
the room's own interactive runs and mounts **read-only** in the tasks that
room files — a task may use what the room knows and report anything new back
there, where a later turn can record it. Runs that serve no conversation get
an empty directory in its place.

## The host's side of the bargain

The host treats the store as **inert bytes** — a standing rule, not a
habit: rsync it, list it, back it up; never run git in it, never parse
it, never execute from it. A box-written `.git/config` or hook is an
execution vector, and this rule is the whole defense.

**Snapshots.** After every run that changed the store (and on a daily
sweep), the host takes an rsync snapshot into
`data/channels/<slug>/store-snapshots/`, hardlinked against the previous
one so N snapshots cost roughly one full copy plus deltas. The last 14
are kept (`[store] snapshots` in org.toml; `0` disables). A pass that
finds nothing changed keeps no snapshot, so an idle channel's history
doesn't rotate away. The snapshot pass holds the store lock, so a git
repo inside is never captured mid-write, and it records an itemized
change list in the run dir (`store-changes.txt`) — "what did run X
change?" stays answerable.

Snapshots protect against **bad runs, not disk loss** — they live on the
same disk, inside the data root. Disk loss remains what your backup of
`data/` is for.

**Restore** is a real command, and it is always undoable — the current
state is snapshotted before it is overwritten. There is one store per
channel, so a restore covers the whole of it, the room's memory included;
only the coordination locks under `store/.locks/` stay out of both
snapshot and restore, being state rather than content:

```bash
roster channel restore discord-rototo-general --list     # available snapshots
roster channel restore discord-rototo-general            # newest
roster channel restore discord-rototo-general --from 20260719-104432.512
```

## Concurrency between instances

Several runs of one channel can hold its store read-write at once.
Coordination is `flock(2)` on files under `store/.locks/` — bind mounts
share the inode, so a lock taken in one box excludes every other box and
the host, and the kernel releases it if the holder dies. The box ships
`roster-lock`:

```bash
roster-lock notes -- python3 update_notes.py
```

runs the command while holding the named lock; the host's snapshot pass
takes the whole-store lock (`store`) for the duration of its copy. For
git repositories in the store no lock is needed if they are kept **bare**
and cloned into `workspace/` to work — concurrent pushes to a bare repo
are atomic ref transactions, and the loser rebases and retries. (Two runs
sharing one checkout is how repos corrupt; the briefing says so.)

The locks are advisory — a run that skips them can tear a shared file.
That is an accepted failure mode: contention is rare, and the recovery is
a restore, not data loss.

## Other granted directories

The store is just the built-in instance of a **host-dir connection**; the
operator can grant more ([connections.md](connections.md)). One
difference matters: roster snapshots only the store. Granting `rw` on any
other directory warns at config load — no gate, no snapshots; a bad run's
writes there are unrecoverable by roster.
