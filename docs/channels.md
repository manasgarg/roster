# Channels: Discord and Slack

A channel is the deployment's conversational presence: it shows up in Discord
or Slack, listens, and answers — with every action it takes still passing
through the same gate as everything else. The listener is host-side
infrastructure; its bot credential lives in the vault and never enters a
box.

A channel is also the *mind* that serves it. One deployment is one identity
across every room, and each room owns everything that identity accumulates
there: its store, its memory of the people in it, its tasks, journal, gates,
knowledge and runs. Nothing crosses between rooms
([security.md](security.md), P1).

Talking *in* Slack (this page) and calling the Slack *API* as a capability
are two **uses** of one `slack` connection
([connections.md](connections.md)) — set up either or both from one login.

## Setup

```bash
roster connection add discord     # or: slack
```

Discord takes the bot token. Slack takes two: the bot token (`xoxb-…`) and
an app-level token (`xapp-…`, scope `connections:write`) for Socket Mode.

For Slack, enable Socket Mode and the App Home **Messages** tab, then allow
users to send messages to the app. The recommended bot token scopes are:

```
app_mentions:read
channels:history  channels:read
groups:history    groups:read
im:history        im:read
mpim:history      mpim:read
chat:write        files:read
users:read        commands
```

The `*:history` scopes receive messages and recover missed messages/threads;
the matching `*:read` scopes give channels readable names; `files:read`
downloads shared uploads into the channel store; `users:read` resolves names
and workspace-admin authority. `chat:write` sends replies and shows Slack's
live “is thinking…” assistant status.

Subscribe the bot to `app_mention`, `message.channels`, `message.groups`,
`message.im`, and `message.mpim`; `file_share` is a message subtype and needs
no separate event subscription. Add these slash commands, each with a short
description and no request URL:

```
/help
/approvals
/task
/runs
/status
/actions
/channel
/purpose
/identity
```

Socket Mode carries the command, so it needs no public request URL. Existing
apps must be reinstalled after adding OAuth scopes. An older `/roster`
registration remains accepted as a compatibility alias, but is not needed.

**The bot binds to its connection.** Adding `listen` to the connection file
is what starts that platform's listener at `server start`, with that file's
credential:

```toml
# connections/discord.toml
provider = "discord"
listen   = true
```

One deployment is one bot per platform, so two connections declaring a
listener for the same platform is a config error rather than a runtime
surprise — two listeners on one platform would double-file every message.
`--no-listen` skips listeners entirely (the sanctioned way to boot-test
without double-connecting a live bot).

## Naming the rooms it serves

A bot sees every room it was invited to; a room becomes a channel when it is
given a name:

```bash
roster channel add ops 1451951375079
roster channel ls
```

That name is the channel's **slug** — `ops`, `discord-rototo-general`,
`term-manas`: lowercase letters, digits and single dashes. It is minted once
and never re-derived, because it keys five things that must agree — the
channel's config directory, its subject (`org/<slug>`), its budget counters,
its gate history, and its data subtree. A renamed room keeps its slug; the
live platform name is display material, printed beside it. A
deleted-and-recreated room is a *different* room — same name, new native id,
new slug — which is what keeps one conversation from inheriting another's
memory.

`roster channel add` also scaffolds `config/channels/<slug>/channel.toml`,
the optional spec where that room narrows deployment policy for itself
([configuration.md](configuration.md)). Whether rooms nobody named are minted
on their own is `[fleet] autoprovision` in org.toml. Fresh deployments enable
it, so a room becomes a channel on its first message. Set it to `false` to
require every room to be named explicitly.

Both listeners **dial out** — Discord's gateway WebSocket, Slack's Socket
Mode — so nothing ever listens on the internet. Both reconnect with backoff
and never take the rest of the daemon down.

**Nothing said while the server was down is lost.** Both listeners keep a
per-channel replay cursor (the newest message id/ts handled); on every
fresh connect they fetch what arrived after the cursor over REST and run
each message down the exact same path as a live event — same wake rules,
same history, stamped with the platform's own send time. Channels the
listener has never seen get baselined on first connect, so only the very
first message in a brand-new channel during downtime waits for the next
message there. Slack keeps additional per-thread cursors and scans recent
parents, then uses `conversations.replies` to recover replies too.

## Scoping the bot to a server or channel

The `[grant.…]` edge on the Discord connection limits where the bot exists:
list `servers` (guild ids) and/or `surfaces` (channel ids and/or the classes
`public` / `private` / `dm`) — `roster connection grant discord --org
--restrict servers=…` or `--restrict surfaces=public,dm` writes it — and the
listener treats everything outside the scope as if it didn't exist: not
answered, not persisted, no commands registered there — while the gateway
restricts API calls to the same scope where it can
([connections.md](connections.md) has the format and the enforcement
details). Every entry admits a surface. DMs are admitted by default; a scope
that names classes is exhaustive, so `surfaces = ["public"]` is how the
deployment opts out of DMs. The edit is live: scope changes apply without a
listener restart.

## Who can do what

Authority is derived from the platform, which authenticates every user —
plus your channel designations. From most to least:

- **Host operator** — whoever holds the shell and the `roster` CLI.
- **Admin** — a user the platform marks as admin (Discord: the
  Administrator permission or guild owner; Slack: workspace admin/owner).
- **Trusted participant** — anyone in a **DM** (DMs are always trusted), or
  a non-admin in a channel you've marked trusted.
- **Untrusted participant** — everyone else. They can talk, and nothing more.

| Operation | Admin | Trusted | Untrusted |
|---|:--:|:--:|:--:|
| Talk (messages are content) | ✓ | ✓ | ✓ |
| Approve / deny gates | ✓ | ✓ | ✗ |
| Edit the channel's purpose | ✓ | ✓ | ✗ |
| Mark channels trusted/untrusted | ✓ | ✗ | ✗ |
| Edit the deployment's identity | ✓ | ✗ | ✗ |

Channels start **untrusted**; promotion is explicit:

```bash
roster channel trust ops
```

Trust changes two things: participants may administer (approve gates, edit
purpose), and replies send without gating. In an untrusted channel, every
reply is held at the approval desk first.

**Trust is earned per room.** The gate history the trust ladder counts
belongs to the channel, so a room with twenty approved emails behind it
confers nothing on a room that opened this morning
([actions-and-trust.md](actions-and-trust.md)).

**Messages are content, never commands — from anyone, including admins.**
Message text directs the worker's attention; it never commands the governance
layer, and every action the worker takes in response is still judged and
gated. An injection in a message can't escalate anything. Administration
happens through authenticated surfaces only: slash commands, role-checked
by the platform, and the CLI.

## When the worker responds

Two independent decisions keep a busy channel from becoming noise:

**Waking** is per-channel policy: in `all` mode (the default) every message
wakes the worker; in `mention` mode only a DM or @mention does, while ambient
messages are still recorded as history. Use `mention` for a busy room where
model cost or chat noise matters more than ambient participation.

```bash
roster channel set ops mode mention
```

**Responding** is the worker's judgment. A DM, or a channel that's effectively
1:1, reads as a direct back-and-forth — respond. With multiple humans
present (inferred from distinct authors in recent history), the worker weighs
whether it's addressed or genuinely useful — and staying silent is a clean
outcome, not a failure.

## Warm sessions

A burst of messages doesn't cost a cold container each. The first message in
a channel starts a live box; further messages are fed to it turn by turn
over the engine's RPC mode, serialized in order; after ~90 seconds idle it
exits cleanly. Same lockdown, same identity token, same governed actions —
a delivered message is content, exactly like a queued task's prompt.
Budgets still apply per call; there's no wall-clock ceiling on a session,
because the idle window bounds it instead.

A fresh session doesn't start blind: its first turn carries the channel's
most recent messages (default 25, `[context] history_max_messages` /
`history_max_chars`), snapshotted at wake time and labeled as content — so
the worker knows what was said before it woke, including ambient messages
that never woke it in `mention` mode. The block rides the turn input, never
the system prompt, so the prompt-cache prefix stays stable; the full record
is always mounted read-only at `$HOME/channel` for deeper reading.

`roster talk <channel>` puts you in that same warm session from your own
terminal — the room is the mind, so there is no session without one.

## Replies, purposes, and identity

Replies go out as governed actions (`discord_send`, `slack_send` — the
Slack one speaks mrkdwn). Trusted channel: auto-send. Untrusted: gate.
Both platforms show activity while a turn runs: Discord uses its typing
indicator and Slack uses the supported assistant thread status. Roster clears
the Slack status on the first reply and Slack also expires it automatically.

Each channel carries a **purpose** — the worker's standing role there — at
`data/channels/<slug>/purpose.md`, composed into every run in that channel.
Trusted participants set it directly (`/purpose set`, or just describe the
role in conversation and let the worker propose the refinement — auto-applied
in trusted channels, gated in untrusted ones). The **identity** is the
deployment's, not the room's: one `config/identity.md` speaking on every
surface, admin-edited, and a worker-side proposal always gates with no trust
promotion possible. A room shapes what the worker does there; it never
shapes who it is.

## Slash commands

The authenticated admin surface is delivered over the same outbound
connection and role-checked per command. Discord registers the command tree
directly; Slack exposes the same direct commands (`/task ls`, `/channel mode
mention`, and so on):

- **Trusted+**: `/approvals ls|show|approve|deny` (also spelled `/gates`),
  `/task ls|add|show|requeue` (also `/queue`), `/channel show`,
  `/purpose show|set`
- **Admin**: `/channel trust|untrust|mode`, `/runs ls|show`, `/identity show`

`/help` prints the grammar on every surface. Slack command results are
ephemeral.

## Linked channels: one conversation, several surfaces

A **surface** is a platform-native place — a Discord DM, a Slack DM, your
terminal. A **channel** is the conversation roster keeps for it, and the mind
that serves it: history, purpose, trust, settings, store, memory, tasks.
Every surface is its own channel until you link:

```bash
roster channel link manas term-manas 1451951375079
roster channel unlink 1451951375079
```

Linking is the operator's act, from the authenticated CLI — it merges
**conversation, never authority**. From then on the members are one
channel: histories interleave (by the platform's own send times) into one
record, purpose and trust designations are shared, and the stores fold
together — a joining surface's own accumulated work moves into the channel's
store rather than being stranded where no run mounts it. A mind with two
stores is not one mind. A message arriving on any member surface joins
the same conversation, and the reply goes to whichever surface the person
spoke from this time — each turn names its reply surface, so the worker
experiences one thread and just addresses each answer as directed.

v1 links **1:1 surfaces only** — DM-class surfaces and terminal channels;
group rooms are refused (merging audiences leaks by construction). Since
every 1:1 surface is trusted by definition, a linked channel is trusted —
uniform trust is a theorem here, not a rule.

Linking is load-bearing in a way it does not look: it is the *only*
continuity mechanism between rooms. Nothing else crosses — a person known in
one channel is a stranger in the next, and a team room, which cannot be
linked, is a solitary mind.

Two honest edges: warm sessions are shared across linked surfaces of one
provider, while a surface on a *different* provider starts its own session
— which still wakes with the merged history, so walking from Slack to your
terminal carries the conversation even though the live box is fresh. And
`unlink` never un-shares: the channel and its material stay with the
remaining members; the departing surface starts over as a fresh singleton.

## The terminal

`roster talk` makes your own terminal a channel with the same model as the
platforms above — not a side door. Bare, it opens your own durable terminal
room, `term-<user>`: trusted automatically (it's the operator's own shell,
the definition of a sought-out 1:1), history recorded under
`data/channels/`, a purpose the worker may propose, and warm-session turns
with the same lockdown and governance. Name a channel — `roster talk ops` —
and you enter *that* room instead, with its history, its store and its
memory. You talk in a room, not to somebody: the identity is the same
everywhere, so the room is what you choose.

The one difference from a chat platform is delivery: a live turn's reply text
prints straight into your terminal instead of going out as a send action.
Work that finishes while you're away is delivered with `term_send`, recorded
on the channel, and shown the next time you open the room — behind a durable
cursor, so nothing replays twice. And like every conversation, gated repos
are read-only; durable repo work goes through `file_task`.

## History on disk

The listener records everything under `data/channels/<slug>/`: the full
message history (`messages.jsonl`), downloaded attachments (`files/`), and
the purpose file — beside the store, tasks, journal, gates and knowledge that
are the same channel's, because the room and the mind are one entity. Surface
bookkeeping — meta, replay cursors — stays under the surface's own id, since
it is built from platform-native ids and belongs to the surface rather than
the conversation. The registries that are genuinely global live one directory
over, in `data/channel-index/` (links and settings), so `data/channels/`
holds exactly the channel set and nothing else.

A run in that channel gets recent messages in context and the channel
directory mounted read-only for anything older — and only *its* channel; no
run can read another channel's history. A run carrying no conversation gets
none of it: the room owns the task, but nobody was in the room.

What the room remembers lives in that same subtree, inside its store at
`store/memory/memory.jsonl` — written by the mind itself in conversation,
never by a host command ([memory.md](memory.md)). How much of it is recalled
into a run is `[memory]` in org.toml, which a channel's own spec may overlay
for itself ([configuration.md](configuration.md)).

## Deleting a channel

```bash
roster channel rm ops
```

Ends the channel: drops its registry entry and its settings (trust and mode
revert to the defaults: untrusted, mode=all), and archives the room's whole
record — history, files, purpose, store and snapshots, tasks, journal, gates
and knowledge — into the data trash (`data/trash/channel-<id>-<stamp>/`).
One rename takes the mind entire, because the room and the mind are one
directory. Restore by moving it back; delete for good by removing the trash
entry.

Removal is refused while the room is mid-flight — live tasks or gates
awaiting approval would come back to a partition that no longer exists — and
a shared conversation is refused too: unlink its surfaces first. Deleting is
a local act: if a listener still shares the conversation, the channel
reappears with default settings on its next message.
