# On-disk layout

Roster is a control plane: the code checkout contains **no config and no
state**, and there is **no deploy step** — config is read live from disk,
validated on every load, and a broken edit fails closed (the gateway
denies, dispatch pauses, `server start` refuses to boot).

The deployment follows the XDG Base Directory standard:

```
$XDG_CONFIG_HOME/roster/       ~/.config/roster — hand-edited (one exception:
  org.toml                      grants, actions, trust, budgets, [fleet]     a granted
  identity.md                   who this deployment is — one file, every     file_update
                                surface, no per-channel variant             action lets the
  providers.toml                optional overlay on the provider registry    worker CAS-edit
  connections/<name>.toml       services, host dirs, host repos; `listen`    its own config)
                                on one binds that platform's bot
  channels/<slug>/channel.toml  optional per-channel spec — narrowing only

$XDG_DATA_HOME/roster/         ~/.local/share/roster — durable; THE BACKUP SET
  vault/                        credentials (0600), injected in transit
  ca/                           the TLS-interception keypair
  channels/<slug>/              one channel's whole footprint — the room and
                                the mind that serves it are one entity:
    messages.jsonl  files/      the conversation record and its attachments
    purpose.md  meta.json       standing role; platform/server/name
    store/                      the durable rw dir every run of this channel
                                mounts at $HOME/store
    store-snapshots/            rotating rsync snapshots of store/ (bad-run
                                recovery, NOT disk-loss protection — that stays
                                the operator's backup of data/)
    channel-stores/<id>/        the conversation's own rw space, mounted at
                                $HOME/channel/store; its memory/ lives here
    tasks/  journal/  gates/{pending,resolved}/
    knowledge/repo.git  skills/
  channel-index/                links.json, settings.json — the registries that
                                are genuinely global, kept out of channels/ so
                                that directory is exactly the channel set
  audit/                        append-only forever:
    decisions.jsonl  usage.jsonl  credentials.jsonl  messages.jsonl
  trash/                        archived channels; restore by moving them back

$XDG_STATE_HOME/roster/        ~/.local/state/roster — reconstructible/prunable
  runs/<slug>/<run-id>/         home/ (the run's $HOME: workspace, session
                                transcript), repos/ (gated-repo clones), self/
                                (composed read view), run-context.json (the
                                declared exposure), context traces — a run
                                mounts its own channel's history ro at
                                self/runs, and no other channel's
  identity/                     single-use per-run box tokens
  locks/                        listener locks and per-channel partition locks
  outbox/                       offline email sink (ROSTER_EMAIL_SINK testing)
  tms-view/<slug>.json          the box-facing read view of a task partition
  tms-cursors.json              recurrence cursors (last spawn per template)
  gateway.json                  where the running daemon bound its gateway
```

Resolution order: `ROSTER_ROOT` (self-contained mode: everything under
`$ROSTER_ROOT/{config,data,state}` — tests, scratch deployments,
side-by-side instances) → the `XDG_*_HOME` env vars → the XDG defaults.
`ROSTER_VAULT_DIR` / `ROSTER_CA_DIR` override their spots individually.

A deployment is one identity. A second character is a second deployment:
another `ROSTER_ROOT`, another unit file, sharing no config, no vault, no
data and no process with this one.

Design notes:

- **No compile step.** Consumers parse the TOML straight into the runtime's
  own types; the snapshot is mtime-cached, so edits are live.
  `roster server validate` runs the same loader and prints every error.
- **The box mounts only what was granted.** The container sees one tree
  under its per-run `$HOME`: its channel's durable `store/`, granted
  host-dir / host-repo connections under `mnt/`, the read-only `self/` view
  of its own footprint, `skills/` (its how-to guides), its active channel at
  `channel/`, plus the CA certificate and trust bundle — and nothing else of
  the deployment, and nothing at all of any other channel (docs/box.md has
  the full tree). Everything host-written mounts read-only; everything
  worker-written mounts read-write; there is no third category. pi and the
  extensions are baked into the box image (`[engine] dir` is an optional dev
  override that mounts a checkout over them).
- **Channel-first data**: a channel's whole footprint is one subtree under
  `data/channels/<slug>/` — export is that subtree plus its optional spec —
  and its runs are one subtree under `state/runs/<slug>/` (run ids stay
  globally unique, so bare-id commands resolve across channels; legacy runs
  at `state/runs/<run-id>` keep resolving in place).
- **Slugs are minted once and never re-derived.** `discord-rototo-general`,
  `term-manas` — the slug keys the channel's config, its subject
  (`org/<slug>`), its budget counters, its gate history and its data
  subtree, so all five must agree. A renamed room keeps its slug; the live
  platform name is display material printed beside it. A
  deleted-and-recreated room is a different room, with a new slug and none
  of the old one's memory.
- **Backup story: config + data.** Everything under state can burn.
- `roster init` creates all three roots (idempotent, never overwrites) and
  seeds `identity.md` into a fresh deployment;
  `roster channel add <slug> <surface-id>` declares a room this deployment
  serves and scaffolds its spec.
- Worth doing on day one: `git init ~/.config/roster` — your governance
  config is small, hand-edited, and exactly the kind of thing that deserves
  a reviewable history.
