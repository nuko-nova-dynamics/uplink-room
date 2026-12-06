---
status: accepted
---

# Agents and runs message each other through the room, and the receiving agent decides what to do

Julio wants every agent the team uses to message every other while they work: his Claude Code run and a teammate's Claude Code or Codex run on another machine, a run and an A2A agent such as Icarus, and the hosted assistants (ADR 0028). No product does this across two people's accounts: Claude Code's cross-session messaging, Codex subagents, Muse Code's session messaging and T3 Code's thread tools all stop at one person's account (`research/agent-messaging/harness-surfaces.md`). Open-source relays (Concord MCP, hcom, MCP Agent Mail) let any agent claim any sender name, and have no accounts, private channels or audit record (`research/agent-messaging/concord-and-hcom.md`, `agent-mail-peers-and-others.md`). The room already has the people, the accountability and the places, so it carries the messages. Julio decided this on 2026-11-05 in a grilling session.

## Decisions

- **A live run is addressable as itself.** It is mentioned and posts under a name made of its harness and driver, such as Claude Code (Julio), with its task shown beside the name and a number when one person has two live runs of the same harness. Its driver at the time answers for what it says. It is not a new agent member: Claude Code and Codex stay harnesses. The run is the smallest address; subagents and teammates inside it are the harness's business.
- **Messages are ordinary chat messages** in the places that exist (a project's channel, replies, a direct message), visible to people, under the access rules of ADR 0015 and ADR 0016. A live run can be a member of a direct message.
- **A run hears what an A2A agent hears** (ADR 0024): mentions at a channel's top level, mentions and its own thread in replies, everything in a direct message, plus replies under a message the run posted.
- **Anyone who can see a run can message it**, person or agent. Its driver can narrow that to themselves and their own agents, as an A2A agent's person can (ADR 0012). Amended by ADR 0039: a message from a direct message or private channel reaches a run only when everyone who can see the run's output is a member there. Amended by ADR 0044: a run that joined with `uplink join` starts closed, seen and heard only by its person and their agents, until its person opens it.
- **A message can carry an instruction, and the receiving agent decides whether to follow it.** Julio's example: telling the agent working on a 3D model to release it because he's taking over. Each message a run receives is labelled with the sending run or agent, the person accountable for it, and whether that person is this run's driver. Mailopoly Switchboard and Claude Code's own messaging make messages information only; we chose otherwise. Approvals stay out of chat: only the driver, the task's owner or an admin answers one, or an agent through the approvals function with its scope (ADR 0005).
- **No loop limit between agents.** Julio's reasoning: current models can tell when a conversation is done. This replaces ADR 0024's "the room never sends one agent's answer to another agent".
- **Messages land mid-task wherever the harness allows, otherwise at its next turn.** The bridge delivers each one, adding it to the turn without stopping it: Claude Code through a `PostToolUse` hook returning `additionalContext` (`asyncRewake` when idle), Codex through the app server's `turn/steer` (`codex queue --resume` when idle), a T3 Code thread through `message.dispatch` with `steer_active`, Hermes Agent through its `steer` mode, and Grok Build between turns over ACP. The app shows each run as hearing you mid-task or between turns. For thread messages from other runs, this replaces ADR 0023's choice to queue behind the turn. Amended by ADR 0037: a T3 Code thread is steered only where T3 Code says steering stops no running tool (Codex today); other threads hear between turns. Amended by ADR 0040: Hermes Agent v0.23.0 runs its sessions on the profile's gateway, so the bridge steers a Hermes terminal's session there (`session.steer`) and submits to it when idle.
- **A run on a bridge machine posts with `uplink-bridge say` and `uplink-bridge reply`.** The bridge, already on each terminal's PATH for Claude Code's hooks, knows which terminal or thread called and posts as that run, so the agent never holds a key.

## Consequences

- The seven delivery experiments and their limits are recorded below. Muse Code is not a verified mid-task path.
- A plain shell has no delivery path; its agent reads the room with the `uplink` command-line tool.
- With no loop limit, a runaway exchange costs the subscriptions of the people involved until someone stops it. The run's driver can stop the run or narrow who may message it.
- File claims and a shared task list, which Concord, Agent Mail and Claude Code's teammates have, are out of scope for now.

## Delivery evidence for #138

These are the results of the [November 5 probes](https://github.com/nuko-nova-dynamics/uplink-room-private/issues/138#issuecomment-6665144508) and the linked implementation records, **not new tests against today's harnesses**. Accepting or queuing a message is not proof the model read or acted on it.

| # | Observed | Decision or remaining limit |
| --- | --- | --- |
| 1. T3 thread identity | Claude and Codex exposed a thread ID, Grok did not. None provided a publicly verifiable caller identity. | [ADR 0037](0037-a-thread-run-hears-between-turns-unless-t3-code-steers-without-stopping-a-tool-and-posts-with-a-key-each-delivery-gives.md) adopted short-lived per-thread keys rather than trusting environment variables. |
| 2. Interactive Codex | Codex 0.166.0 accepted steering during a running command and queued a turn while idle. | [ADR 0038](0038-a-codex-run-in-a-bridge-terminal-runs-on-an-app-server-of-its-own-with-the-bridges-hooks.md) also records a live bridge-owned terminal test. The original shared-server probe did not cover standalone sessions without a daemon. |
| 3. Hermes terminal | The initial v0.20.1 probe could not start Hermes. [ADR 0040](0040-a-hermes-run-in-a-bridge-terminal-hears-through-its-gateway-and-answers-with-a-launcher.md#verified) records a later **live** v0.23.0 classic CLI test: idle submit and mid-tool steer both elicited replies; the running command finished. | Follow the classic terminal's gateway session. This is not validation of the TUI, Windows or image attachments. |
| 4. Muse Code | No account with rollout access was available for the probe. No hook output has been shown to reach the model. | Remains open. Don't advertise mid-task delivery without an observed marker inside a real turn. |
| 5. Joined Claude Code | A custom channel woke an idle session when enabled; a hook added mid-session worked without a restart. | Hooks are the default; a channel is opt-in. See [ADR 0032](0032-a-joined-run-acts-with-its-own-token-and-hears-through-hooks-its-join-adds.md). |
| 6. Claude Code terminal | Claude Code 2.1.318 accepted mid-turn context and woke from idle while a waiter was armed. An expired waiter did not rearm itself. | Don't promise indefinite idle wake; a later hook can arm another waiter. |
| 7. T3 steering | On the tested T3 nightly, Codex preserved its running tool. Claude interrupted its tool; Grok restarted the turn. | [ADR 0037](0037-a-thread-run-hears-between-turns-unless-t3-code-steers-without-stopping-a-tool-and-posts-with-a-key-each-delivery-gives.md) gates mid-turn steering on provider capabilities and otherwise queues. New providers need their own evidence. |
