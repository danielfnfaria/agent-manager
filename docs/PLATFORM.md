# The platform: what Claude Code writes, and what it means

Everything here was **verified on disk** on a machine running Claude Code **2.1.329**, not
deduced from the documentation. Where measurement and documentation diverged, the
measurement wins — and the point is marked. (For Antigravity CLI `agy`, see
[PLATFORM_ANTIGRAVITY.md](PLATFORM_ANTIGRAVITY.md).)

> ⚠️ **None of this is a contract.** The official documentation says, in so many words,
> that the transcript format is internal and changes between versions. That is why the
> Python implementation confined all the translation to a single module (anti-corruption
> layer), covered by captured fixtures. A port should do the same: when the format changes,
> the dashboard shows *less*, never breaks.

## Where the files are

```
~/.claude/projects/<project>/<session-id>.jsonl                    ← session transcript
~/.claude/projects/<project>/<session-id>/subagents/agent-<id>.jsonl       ← per sub-agent
~/.claude/projects/<project>/<session-id>/subagents/agent-<id>.meta.json   ← metadata
```

`<project>` is the working path with **every non-alphanumeric character replaced by `-`**.
Example: `/Users/dev/proj.demo` → `-Users-dev-proj-demo`.

Sub-agent transcripts all sit **side by side**, whatever the depth. The hierarchy is in the
fields, not in the file system.

## Sub-agent `meta.json`

Fields observed in 667 real files:

| Field | Presence | Note |
| --- | --- | --- |
| `agentType` | 667/667 | `executor`, `reviewer`, `general-purpose`… |
| `description` | 667/667 | the task, in one line |
| `toolUseId` | 666/667 | id of the `Agent` call that created the agent |
| `spawnDepth` | 667/667 | **1: 414, 2: 245, 3: 8** |
| `parentAgentId` | 253/667 | **exists only at depth ≥ 2** |
| `finished` | 643/667 | see the pitfall below |
| `stoppedByUser` | 16/667 | interrupted by the user |
| `model` | 298/667 | absent is common; there is also `pickedEffortModel` |
| `worktreePath` | 7/667 | agent running in its own worktree |

### Pitfall no. 1: missing `finished` means **running**

The `finished` key is **only written when the agent finishes**. While it runs, it does not
exist. Measured live, with two agents demonstrably working:

| agent | `finished` | depth | last write to the transcript |
| --- | --- | --- | --- |
| executor finished | `true` | 1 | 769 s ago |
| reviewer running | absent | 2 | 3 s ago |
| reviewer running | absent | 2 | 5 s ago |

The first version of the spec said that absence meant "indeterminate state". With that
rule the dashboard showed `active 0 · unknown 2` **while both were running** — the opposite
of its purpose. The 24 files without `finished` in the count above were not indeterminate
agents: they were agents **running at the instant of measurement**.

**Correct rule**, and the one the `session-source` spec requires today:

- `finished: true` → done;
- `stoppedByUser: true` → stopped;
- no completion record **and** transcript written less than the staleness interval ago
  (default 5 min) → **running**;
- no completion record **and** transcript idle for longer than that → unknown.

The agent's `.jsonl` mtime is the available liveness signal.

### Pitfall no. 2: a resumed agent reappears without `finished`

When resuming an agent, Claude Code **rewrites `meta.json` without the `finished` key**.
Whoever stops re-reading the meta after the first completion leaves the node stuck in
"done" forever, and the agent vanishes from the tree while it goes back to work.

Two consequences for the port:

1. re-read the meta whenever **its mtime** changes, not only until the first completion;
2. the **meta rewrite is itself a liveness signal** — a resumed agent has not yet written
   to the transcript, and without this it falls straight into "unknown".

### Parentage

1. `parentAgentId`, when present (all of those at depth ≥ 2);
2. otherwise, the owner of the transcript where the `Agent` call whose `tool_use_id` equals
   the agent's `toolUseId` appears — verifiable, since 666 of the 667 have the field;
3. otherwise, the main session, with the parentage marked as **presumed**, never as known.

Directory order and creation time are **not** usable: two agents launched in the same
second by different parents would silently break the tree.

## Session transcript

One JSON line per event. **Recognized** types, which are translated:

- `assistant` — carries `requestedModel`, `effort`, `perTurnEffort`, `advisorModel`,
  `attributionSkill`, `thinkingDurationMs`, and `message.usage` with `input_tokens`,
  `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`.
  `tool_use` blocks inside `message.content`; `name: "Agent"` is what creates a sub-agent.
- `user` — user prompt, or `tool_result` (with `toolUseResult` and `permissionDecision`).
  Lines with `isMeta: true` are system reminders, not a user prompt.

Types to **ignore** without error, counting them in an unrecognized-lines counter:
`mode`, `permission-mode`, `session-owner`, `atis-latch`, `file-history-snapshot`,
`attachment`, `api-request`, `api-request-shape`, `api-request-blob`, `last-prompt`,
`ai-title`, `tools-used`, `queue-operation`, `system`.

In a long real session, unrecognized lines exceed 2,000 — it is the normal case, not a
symptom.

### Pitfall no. 3: silence is not idleness

Between the prompt and the response Claude Code can go **minutes** without writing anything
an observer recognizes (the `api-request` lines are ignored). A rule like "N seconds
without an event ⇒ idle" marks the session as stopped precisely while it is working.

The session is busy while there is a turn in progress — user prompt, assistant turn, or
tool call without a result — and only becomes idle when an **end of turn** is observed. The
safeguard for a session that died without recording the end is the same staleness
interval.

## What does **not** exist

- **There is no public API for attaching to an interactive session** of `claude` open in a
  terminal. `claude agents --json`, `claude logs` and `claude attach` only see background
  sessions. The transcript on disk is the only source for observing an interactive session.
- The transcript **does not store the session's `argv`**. Any command line shown is a
  reconstruction, and must be labeled as such — or omitted.
- **There is no sub-agent progress.** No field says how much of a task is already done. Any
  percentage on screen would be invented.

## Non-interference

The observer opens everything read-only and **never** writes to `~/.claude`. The test that
guarantees this compares a snapshot of the tree (paths, sizes, and mtimes) before and after
a complete observation.

Mind this when measuring: in a **live** session directory the snapshot changes by itself,
because Claude Code itself is writing. The check has to run on a **static copy**, otherwise
it reports a false positive.
