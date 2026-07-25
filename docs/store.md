# The store

Every channel has one durable directory: `data/channels/<slug>/store/`,
bind-mounted read-write at `$HOME/store` in **every** run that channel owns
— chat session, queued task, CLI run alike. It is that room's own space: no
reserved layout, no filename rules, no review gate. Notes, records, working
files, project directories, whole git repositories — the worker organizes it
the way it wants to find things again, and the briefing tells it so.

No other channel can reach it. The store is not scoped by a rule the model
is asked to observe; it is simply the only store bind-mounted into that
container, which is what makes the channel a real confidentiality boundary
(P1 in [security.md](security.md)).

The store is an ordinary [connection](connections.md) under the hood — an
auto-provisioned rw host-dir grant — which is why it appears in
`roster connection ls` alongside everything else.

## The room's memory

A conversation's memory of its people lives with the conversation, at
`$HOME/channel/store/memory/memory.jsonl` — not in the global store and not
anywhere another room can read. The practice belongs to the worker: the
briefing teaches it to consult that file when someone rings familiar and to
record what deserves keeping; the host only reads it into each run's input
([memory.md](memory.md)).

Writing it is the room's privilege. The memory directory mounts read-write
in the room's own interactive runs and **read-only** in the tasks that room
files — a task may use what the room knows and report anything new back
there, where a later turn can record it. Runs that serve no room have no
memory at all.

## The host's side of the bargain

The host treats the store as **inert bytes** — a standing rule, not a
habit: rsync it, list it, back it up; never run git in it, never parse
it, never execute from it. A box-written `.git/config` or hook is an
execution vector, and this rule is the whole defense.

**Snapshots.** After every run that changed the store (and on a daily
sweep), the host takes an rsync snapshot into
`data/channels/<slug>/store-snapshots/`, hardlinked against the previous
one so N snapshots cost roughly one full copy plus deltas. The last 14
are kept (`[storage] store.snapshots` in org.toml; `0` disables). The
snapshot pass holds the store lock, so a git repo inside is never
captured mid-write, and it records an itemized change list in the run
dir (`store-changes.txt`) — "what did run X change?" stays answerable.

Snapshots protect against **bad runs, not disk loss** — they live on the
same disk, inside the data root. Disk loss remains what your backup of
`data/` is for.

**Restore** is a real command, and it is always undoable — the current
state is snapshotted before it is overwritten:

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

## The conversation's own space

Beside the working store, the conversation itself has a durable space —
`data/channels/<slug>/channel-stores/<id>/`, mounted read-write at
`$HOME/channel/store` in exactly the runs that carry that conversation
(live sessions and relays; a clean task gets neither the history nor this
space — conversation material follows the conversation). Linked surfaces
share it by construction, since they are one conversation. It is where the
room's memory lives, and the briefing tells the worker what else belongs
here: material about this room and its people, rather than its working
files.

These ride the same snapshot rotation as the store (a reserved
`.channel-stores/` subtree in each snapshot), and restore can pick either
side:

```bash
roster channel restore term-manas                 # the working store
roster channel restore term-manas --channel manas # the conversation's space
```

## Other granted directories

The store is just the built-in instance of a **host-dir connection**; the
operator can grant more ([connections.md](connections.md)). One
difference matters: roster snapshots only the store. Granting `rw` on any
other directory warns at config load — no gate, no snapshots; a bad run's
writes there are unrecoverable by roster.
