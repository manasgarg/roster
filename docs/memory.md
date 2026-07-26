# Memory

A conversation's memory of its people lives in that channel's
[store](store.md), at `store/memory/memory.jsonl` — a plain file the worker
reads, writes, and organizes itself. There are no memory actions and no
host-owned note store; the host's one piece of machinery is **recall**: a
bounded window into that file, compiled into every run's input as an
advisory block (pinned notes first, then newest; `[memory]` in org.toml
bounds it — [configuration.md](configuration.md)). A note whose record
carries `forgotten`, `disabled`, or `op: "forget"` drops out of recall; a
later record with the same `id` supersedes the earlier one. The runtime
policy and the channel's own memory skill teach the practice: consult memory
when a person or place rings familiar, record what deserves keeping one
fact at a time, and append a forget record rather than deleting a line when
something stops being true.

Two structural facts shape how memory behaves:

- **Memory belongs to the room, and the wall is the mount.** Every channel
  has its own store, and a run is provisioned with exactly one channel's, so
  a run serving one room has no path to another room's memory — the
  separation holds whatever the model decides about discretion (P1 in
  [security.md](security.md)).
- **The person-space boundary survives where it is enforceable.** Gated
  repos ([repos.md](repos.md)) refuse pushes from runs that carried
  interaction content, and the participant scan checks pushed files and
  task prompts. Memory in the store is deliberately outside that system —
  it is *for* person-facts.

Who may write it follows the kind of run. A conversation — the room's own
warm session — holds `store/memory/` read-write, and is the only kind of run
that ever writes memory. A task the room filed gets it read-only: the task
may use what the room knows and report anything new back to the room, where
a later turn can record it. A run that serves no conversation sees an empty
directory, because those runs hold writable gated-repo checkouts and the two
must never meet.

What people can see and change: the store is on the host
(`data/channels/<slug>/store/`), so the operator can read and edit memory
files directly, and the snapshot rotation (`roster channel restore`) covers
them like everything else in the store.

The channel's raw run history (transcripts, prompts, outcomes) is also
readable at `$HOME/self/runs/` — memory is what the worker distills;
`self/runs/` is the undigested record it can always go back to.

Runs record **provenance** — which provider, channel, and user a run served
(`run-context.json` in the run dir). That record is the input to the
clean-room rule and the participant scan ([repos.md](repos.md)); it is
attribution, not memory.
