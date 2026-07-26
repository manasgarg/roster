# Plan: one identity, one room per mind

Status: planned (2026-07-25). Supersedes decisions 9–12 of
[channel-semantics.md](channel-semantics.md).
Scope: delete the **worker** entity; make the channel the unit that owns
everything the model writes; give the deployment exactly one identity. A
second persona becomes a second deployment rather than a second worker.

## Motivation

Three entities do the work of one. A **worker** is a mind with a store,
memory, knowledge, a queue and an identity; a **channel** is a room it
shows up in; and the pair `(worker × channel)` owns a *second* store, a
second memory, and a warm session. The double-keying arrived five days
ago in [channel-semantics.md](channel-semantics.md) as the honest answer
to a real question — two workers might serve one room, so their stores
must not share a filesystem. That question dissolves once one channel is
one mind.

Two pressures made this the shape:

1. **P1 concedes what it cannot enforce.** [security.md](../security.md)
   states that the worker is the confidentiality boundary and then admits
   it refuses to fake walls inside one mind: "if two contexts must never
   mix, deploy two workers." Every deployment therefore carries a rule the
   system asks the model to observe rather than one it enforces. Making
   every room its own mind turns the concession into the mechanism.
2. **A persona is not a partition.** Two workers in one deployment share a
   daemon, a config root, a vault and a process. That is the weakest
   isolation in the system, used for the strongest claim in it. `ROSTER_ROOT`
   already makes side-by-side deployments a one-variable operation, so
   persona isolation should be root-and-process isolation.

## The model

| Layer | What it is | Cardinality |
|---|---|---|
| **Deployment** | the identity, grants, budgets, connections, bots | exactly 1 |
| **Channel** | a room, and everything the mind writes there | 0..N |
| **Surface** | a platform-native place routed into a channel | 1..N per channel |

One character with perfect room-based compartmentalization. What the
operator authors is shared; what the model writes is not:

| Shared — operator-authored, trusted side | Per channel — model-written |
|---|---|
| `identity.md`, grants, budgets, actions, trust rules | store, memory, queue, journal |
| connections and bot credentials | gates, knowledge, skills, runs |
| skill seeds, runtime policy | purpose, history, files |

Sharing trusted-side config is not an information leak, so it stays in
one place. Everything downstream of the model is partitioned.

## Decisions (locked)

1. **One identity per deployment.** `config/identity.md`, singular. No
   per-channel identity, no persona on connections, no worker specs. The
   deployment *is* the persona: the same character on Discord, Slack, the
   terminal, and anything added later.
2. **A second persona is a second deployment.** Its own `ROSTER_ROOT`, its
   own unit, sharing nothing — not a second worker inside this one.
3. **The worker entity is deleted outright.** No template, no profile, no
   `config/workers/`, no `worker` noun in the CLI.
4. **Grants and budgets are deployment-wide, narrowed per channel.** A
   channel override may only tighten. This requires flipping rule order to
   `[connection, channel, org]` — today the vector is
   `[connections, org, workers]` and both the judge and the trust ladder
   are first-match-wins, so a per-entity rule can never override an org
   rule.
5. **Total isolation of what the model writes.** Store, memory, queue,
   journal, gates, knowledge, skills — per channel, with no read-through
   fallback across the boundary.
6. **Exposure is declared by the host, never inferred from identity.** See
   below; this is the one piece that is not a rename.
7. **The heartbeat is deleted; the pulse is the dispatch loop.** The tick
   is host-side with no box and no model call. Periodic work is an ordinary
   per-channel recurring template, visible in `self/schedule.json`.
8. **Auto-provision defaults off, and never provisions a non-text
   surface.** Ten of sixteen channels in the reference deployment have
   never carried a message; four are Discord *categories*. Minting a mind
   with a store for each is indefensible.
9. **Channels get immutable slugs.** `discord-rototo-general`, `term-manas`
   — minted once at materialization, keyed on the native id, never
   re-derived. They key config, subject, budget counters, gate history and
   the data subtree; re-deriving on rename would orphan all five. A renamed
   room keeps its slug; a deleted-and-recreated room gets a new one.
10. **Skills and knowledge are lazy.** The skills canonical is shared and
    forks per channel on first write; knowledge repos are never created
    eagerly. Isolation covers what a room authors, not what the host seeds.

## Exposure: the predicate that cannot be inferred

`RunContext::carries_interaction()` gates whether a gated repo mounts
writable. Today it reads:

```rust
self.channel_id.is_some() || self.user_id.is_some() || self.inbound
```

That works because `channel_id: None` is meaningful: the `file_task`
bridge carries routing in `Tags` and provenance in `context`, so a filed
task comes back channel-less and stays clean-room eligible. Once the
channel *is* the mind, `channel_id` is never `None`, the disjunction is
always true, and every gated repo goes permanently read-only — a failure
that looks exactly like the boundary working.

So the run declares what entered it:

```rust
pub enum Exposure {
    /// No utterance, participant id, room history or room memory reached
    /// this run. The channel is the run's OWNER, not its audience.
    Clean,
    #[default]           // an unset field must never open the door
    Conversation,
}
```

`RunContext.channel` is always set (identity); `exposure` is the
predicate's backing field, host-set at ~8 birth sites, absent from every
box-writable document. The old provenance derivation stays as a
**structural floor** — participant identifiers force the exposed answer
even if a producer forgets to declare — and `channel` is deliberately not
part of it.

Sessions and relays are born `Conversation`. `file_task`, recurrences, CLI
filings and `roster run` are `Clean`. **Gate continuations inherit the
gate's exposure**: the continuation prompt embeds gate result text
verbatim, so filing it `Clean` would be a laundering path.

Two invariants ride with it:

- **The predicate is evaluated once per run** and feeds all three
  consumers — the room-record mount, memory recall, and gated-repo
  provisioning. Three independent branches is how a clean run ends up with
  both a writable clone and the room's history mounted.
- **`/pihome/channel` is composed per run**, not bound wholesale. The
  channel directory now also holds gates, tasks and canonical repos;
  binding it whole hands the box its own gate files.

What this buys back: `state/runs/<slug>/` holds one room's transcripts
instead of every room's, and clean runs can take a host-written run index
in place of the full history mount — closing a hole
[repos.md](../repos.md) currently confesses rather than fixes.

## Non-goals

- **Multi-persona tooling.** A second deployment is `ROSTER_ROOT` plus a
  unit file. Scaffolding for it is a separable follow-up.
- **Linking group channels.** Linking stays 1:1-only
  ([channel-semantics.md](channel-semantics.md) decision 6), which means a
  team room is a solitary mind. This plan does not revisit it, but it
  becomes load-bearing here in a way it was not before: linking is now the
  *only* continuity mechanism between rooms.
- **A person entity.** Still deferred, and more consequential now — a
  person known in two rooms is two strangers.
- **Cross-room recall of any kind.** That is the point, not an oversight.

## Compatibility

There is no compat shim. `config/workers/` present on disk is a fatal
loader error naming the migration command — the same posture `[[trigger]]`
already takes. Silently ignoring it would boot the deployment with zero
grants: the bot goes mute while the gateway denies everything, which reads
as a bug rather than a migration.

Two read-side shims last one release: native platform ids continuing to
resolve to slugs, and gate files parsing their old `worker` key via a
serde alias.

**The box image needs a pinned tag.** `DEFAULT_BOX_IMAGE` tracks `:latest`
and the host re-pulls on every start, so publishing a new box would break
every older deployment on its next restart — this change alters the
`$HOME` map and the box-side tool descriptions. Cut a versioned tag and
pin it for this release.

## Sequencing

Each stage builds, passes `just check`, and leaves the system coherent.

1. **Stable slugs** — mint and register them; native ids still resolve.
2. **Deployment identity** — `config/identity.md`, `[fleet]`, optional
   per-channel overrides.
3. **Listener binding** — moves to a `[listen]` block on the connection;
   the shared-credential check inverts to "one surface, at most one
   listener".
4. **Exposure** — the predicate, its producers, and the single evaluation
   point. Lands *before* records re-key, or there is a window where every
   gated repo is silently read-only.
5. **Records re-key** — tasks, journal and gates move under the channel;
   the heartbeat is deleted; the due index, per-channel cursors and
   per-channel gate locks land with it.
6. **Subject, grants, budgets** — `org/<slug>`, and the rule-order flip.
7. **Migration** — `roster migrate home-room`. The point of no return:
   once a non-home room takes a run, the stores diverge and rollback is a
   hand-merge.
8. **Delete the worker** — paths, the CLI noun, the module, the docs.

## Migration

One worker's material to place; the second persona's subtree goes to
trash. The home room is nominated by the operator, because there is no
automatic answer to which room inherits a mind's accumulated store.

Preconditions are refused, not warned: daemon stopped, config valid, no
pending gates (they would resolve into a partition that no longer exists),
no claimed tasks, every channel slugged.

**The budget check is mandatory.** A per-worker cap re-authored across N
rooms multiplies the effective ceiling by N. The migration computes and
prints pre- and post- effective ceilings per currency and refuses a rising
total unless told otherwise. With one identity the safe answer is simply
to leave the cap at deployment scope, where ancestry already covers every
room.

**Trust is earned per room after this.** A room with twenty approved
emails confers nothing on a new one. That is the correct reading of
isolation, and it is a behavior change to announce rather than let an
operator discover.

## Docs impact (when implemented)

- [security.md](../security.md) — P1 rewritten: the channel is the
  boundary, the walls are real, the deployment is the persona.
- [architecture.md](../architecture.md) — the "what is scoped where"
  table collapses; its closing argument against partitioning becomes the
  thesis.
- [layout.md](../layout.md) — the tree; "worker-first data" becomes
  channel-first.
- [store.md](../store.md) — the two-layer store collapses to one.
- [repos.md](../repos.md) — clean-room stated over declared exposure; the
  `self/runs` confession narrows.
- [configuration.md](../configuration.md), [channels.md](../channels.md),
  [connections.md](../connections.md), [cli.md](../cli.md),
  [work.md](../work.md), [box.md](../box.md), [memory.md](../memory.md),
  [getting-started.md](../getting-started.md), and the root README.
- The prose that ships to the model: the skills seeds and the runtime
  policy text both assert the old two-layer store and must move with it.
