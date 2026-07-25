# The security model

Roster assumes the worst about the worker: the model can be prompt-injected by
anything it reads, and the code it runs may be malicious. The design goal is
that a *fully compromised* box still can't do real damage — because
everything that matters is enforced outside it, by topology and by the
trusted side, never by prompts.

## Threat model

Untrusted, by assumption:

- Everything inside the box: pi, the extensions, any code the worker writes or
  runs, and the whole container filesystem it can reach.
- Everything the worker ingests: web pages, chat messages, uploaded files,
  emails — and everything it wrote *after* ingesting them, including its own
  memory notes and knowledge records. Injection is reachable through all of
  it.

Trusted: the `roster` binary, the three deployment roots on the host, and
Docker itself. The humans with a shell on the host are the ultimate
authority.

## Principles

The mechanisms below follow five principles; specs and design reviews
reference them as P1–P5.

**P1 — The channel is the confidentiality boundary.** One channel is one
mind. Everything the model writes in a room — its store, that room's memory
of its people, its tasks, journal, gates, knowledge, skills, and its run
history — lives under that channel's subtree and nowhere else, and every run
is provisioned with exactly one channel's material. The wall is a mount, not
a norm: a run serving `#ops` has no path to `#general`'s store because that
path was never handed to its container. Two contexts that must never mix are
two channels, and every room already is one — there is nothing to deploy and
nothing for the model to observe.

What the *operator* authors is deliberately shared: one identity, one set of
grants, one budget, one vault, one bot per platform. Trusted-side config is
not an information leak, so it stays in one place, and a channel spec may
narrow it. A second **persona**, though, is a second deployment — its own
`ROSTER_ROOT`, its own config/data/state roots, its own vault, its own
process, sharing nothing. Persona isolation is root-and-process isolation,
which is stronger than any scoping inside one deployment.

**P2 — Inside a channel, govern acts, not thoughts.** Information flows
freely within one room's mind; enforcement lives where consequences happen:
the gateway for every byte of egress, gates for consequential actions,
budgets for pace. Nothing anyone says in a room can *make* the worker do
anything — it can only make it want to, and wanting meets the same grants
and gates regardless of where the want came from.

**P3 — Facts about people have one home: memory.** Not because information
flow can be fully policed — it can't — but because memory is the only
surface with the right shape for person-data: it belongs to the room those
people are in, it is written only in that room's own interactive runs, and
it is governed by the subject (inspect, correct, forget, retention). A
channel's other durable surfaces — knowledge, the task partition — are read
by every run *of that channel*, so a person-fact written there is de facto
visible to the room's unattended work too, which is exactly what memory's
governance exists to avoid. The participant scans police this norm as
tripwires; they are hygiene, not walls.

**P4 — Provenance is recorded, never trusted away.** Every durable write
names the run that made it and who was in the room: journal events, git
commits, task origins, audit logs. Mixing inside a channel cannot be
prevented, so the promise is traceability and repair — memory corrected,
records reverted, tasks requeued. Structural enforcement is reserved for
what repair cannot undo: an email cannot be unsent (P2), and a mixed mind
cannot be unmixed (P1).

**P5 — Source trust attaches at ingestion and travels as framing.** Every
turn is labeled with its speaker and role; relayed and inbound content
arrives framed as content, never command. The model weighs; the host
enforces.

## The mechanisms

**No route out.** The box joins a Docker bridge network with NAT disabled —
packets to the internet never come back. DNS is a blackhole
(`--dns 127.0.0.1`), closing the resolver side channel. The only exit is the
proxy environment pointing at the gateway, and if the locked network or the
gateway isn't healthy, the box refuses to start rather than run open.

**Nothing worth stealing.** No real credential ever enters the box. The
model key, service tokens, and bot tokens live in a host-side vault; the box
carries structurally-valid sentinels, and the gateway swaps in the real
value in transit — only on requests a rule allows, only toward the hosts
that rule names. Leaking the box's entire environment leaks placeholders.

**Default deny.** The gateway terminates TLS with a host-minted CA (the CA
private key never enters the box) and judges the full request — method,
host, path, headers, body size, even the MCP tool being called. No matching
grant means deny. A broken policy file means deny everything. An unanswered
approval means deny. The floor is always closed.

**Un-spoofable identity.** Each run gets a single-use random token as its
proxy credential; the gateway resolves it to the channel's subject
(`org/<slug>`) on the host side. A box holds only its own token, so it cannot
claim another channel's identity, budgets, or grants — no matter what its
payloads say.

**Budgets as ledgers.** Every governed call is metered and debited against
append-only ledgers, against deployment-wide caps and any a channel narrows
for itself. Over a cap, the gateway refuses (a legible 402, not a hang), and
the counters survive restarts by replaying the ledger. A worker can propose
pace; it can never touch money — caps live in admin-only config off the box
mount.

**Propose, never act.** Consequential actions (send, post, push, edit
identity) exist inside the box only as proposals. The executors holding real
credentials run on the trusted side, and the box has no egress grant to any
write host — so the worst a compromised box can produce is spurious
proposals, each held for a human unless trust was explicitly earned. What the
deployment *is* (its identity file) always requires a human, with no
promotion path.

**Provenance guards the stores.** What the worker learns about the world lives
in a git repository no box can write: a run gets a clone on its own branch and
the canonical repo read-only as `origin`, and the trusted side validates every
push and advances the shared branch. Runs that carried conversation content —
declared on the trusted side when the run is born, never inferred inside the
box — get that clone read-only: person-data cannot be laundered into the
hard-to-erase world store, because the mount, not a text filter, enforces the
boundary. The same declaration decides the other direction, so a run holding a
writable clone gets no room record and an empty memory directory. See
[repos.md](repos.md).

**Everything on the record.** Every gateway decision, action disposition,
credential refresh, and spend line appends to audit logs that nothing
rewrites. Every model input is traced byte-exactly before it's sent. "What
did the worker see, ask for, and cost — and who approved it?" is always
answerable from disk.

## The invariants

Violating any of these is a bug, not a tradeoff:

1. Nothing the worker ingests is trusted — including notes it wrote itself.
2. No secrets in any box, spec, or container image; injection in transit only.
3. No egress except through the gateway.
4. Code and config mount read-only; a box cannot edit its rules, tools, or
   the channel spec it runs under.
5. No matching rule ⇒ deny. Broken config ⇒ deny. Unanswered gate ⇒ nothing
   happens.
6. The worker proposes direction and pace — never capability, money, or trust.
7. Channels relay; they never act. Messages are content, never commands,
   no matter who sends them.
8. Budgets gate proactive dispatch only; work a human filed always runs.
9. Journals, audit logs, and decision records are append-only.
10. Enforcement never lives in a box extension; the box's view (journal,
    briefings) is never the enforcement state.
11. Run identity comes from the host-minted token, never from anything the
    box says.
12. Nothing the model wrote in one channel reaches another: no store, memory,
    history, task, journal, gate, knowledge, skill, or run record crosses.
    Only operator-authored capability — a shared repo or directory
    connection — is granted to more than one.
13. A run's exposure is declared by the host at the run's birth; no document
    a box can write carries it.

## Honest limits

Security claims are worth exactly what their caveats admit:

- **The vault is plain JSON on disk** (mode 0600), not an encrypted store or
  OS keychain. Host compromise is game over — which is true of any design,
  but there's no at-rest encryption layer yet.
- **Token-level spend metering isn't implemented.** Budgets meter what the
  gateway observes directly — request counts, bytes, per-call prices — which
  are un-falsifiable by construction. Per-token cost from response bodies is
  not yet counted, so cap model calls by count, not tokens.
- **The participant scan is a tripwire, not a wall.** It catches names, ids,
  and handles crossing from conversations toward the knowledge store;
  paraphrase gets past it. The hard guarantee is the read-only mount on runs
  that carried interaction content ([repos.md](repos.md)'s clean-room rule),
  not the scan.
- **There is no cross-room continuity, and that is the trade P1 makes.** A
  person known in one room is a stranger in the next: no memory, no history, no
  earned trust follows them, because the gate history the trust ladder counts
  is that channel's own. A room with twenty approved emails confers nothing
  on a new one. The single remedy is `roster channel link`, which merges
  surfaces into one conversation — and it takes **1:1 surfaces only** (DMs
  and terminal channels), so a team room is a solitary mind by construction.
  There is no person entity yet, and nothing recalls across rooms.
- **`tunnel` rules trade visibility for compatibility.** A host you tunnel
  (for cert-pinning clients) is judged on host and port only — the gateway
  can't see inside. Use them knowingly.
- **Single-org.** Multi-tenant isolation is prepared for in the scope model
  but not yet built or adversarially tested.
