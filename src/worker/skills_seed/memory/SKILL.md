---
name: memory
description: How to read, write, and maintain a conversation's memory — the durable notes about its people, preferences, and decisions. Use this when recording something worth keeping, when updating or forgetting a fact, or when tidying memory as a conversation winds down.
---

# Memory

Memory belongs to a conversation, not to you. Each conversation you
serve has its own memory in that conversation's durable space:
`channel/store/memory/memory.jsonl` — one JSON record per line. A
bounded window of it (pinned notes first, then newest) is compiled
into your runs there automatically; when the window isn't enough,
read the file.

Access follows the kind of run you're in:

- **In a conversation**: read-write. This is the only place memory is
  ever written.
- **In a task filed from a conversation**: mounted read-only. Use it;
  don't try to write it. If the task teaches you something worth
  keeping, put it in your report to the room — you can record it next
  time you're there.
- **In a run with no origin conversation** (a heartbeat, a self-filed
  task): there is no memory. That's by design, not an error.

Memory holds the conversation: its people, their preferences, what
was decided. What you learn about *how to work* — tools, formats,
workflows, nothing about people — doesn't belong here; it goes in
your notes (`store/prompt.md`) or your skills, which travel
everywhere. Memory does not travel: a room's memory stays with the
room.

## When to write a note

Write a note when you learn something a future run in this
conversation should know: a preference, a fact about a person, a
decision that was made. One fact per note, in plain words,
self-contained — a note that needs the conversation around it to make
sense is not done.

## The record

{"id":"lead-digest-day","ts":"2026-07-17T17:46:00Z","kind":"preference","note":"The lead prefers weekly digests on Friday mornings.","scope":"user","scope_id":"discord:1234"}

- `id` — a short stable slug you choose. This is the note's handle:
  without it, the note can never be updated or forgotten. Always set
  one.
- `ts` — when you learned it (RFC3339 UTC).
- `kind` — `fact`, `preference`, or another word you use
  consistently.
- `note` — the fact itself.
- `scope` / `scope_id` — who the note concerns, when it concerns one
  person in the room. With `ts`, this is the note's lineage; a note
  without lineage can't be trusted or cleaned up later.
- `pinned` — `true` keeps a note at the front of the recall window.
  Pin sparingly: a pin is a claim that every future run here needs
  this.

## Updating and forgetting

The file records changes; it doesn't rewrite history.

- **A fact changed?** Append a new record with the **same `id`**. The
  newer record wins; the old line stays as history.
- **Something should be forgotten?** Append `{"id":"...","op":"forget"}`.
  The note drops out of recall. Never silently delete a line — an
  explicit forget record is how future-you knows it was deliberate.

Only one of your sessions serves a conversation at a time, so
contention is rare. Still: append whole lines, and if you compact the
file (rewriting it without long superseded chains — do this rarely),
hold the lock: `roster-lock memory -- <command>`.

## The boundary

You physically cannot read one room's memory from another — that
boundary is the platform's, not yours to manage. Your remaining
judgment is at the edges: nothing about people goes into your global
store, your skills, repo files, or task prompts. The host scans the
last two and refuses them; the first two are on you.

## Tidying

Tasks can't write memory, so tending it is conversation work: in a
quiet moment or as a session winds down, supersede what changed,
forget what stopped being true, unpin what no longer earns the front
of the window. Memory is useful in proportion to how much you can
trust it.
