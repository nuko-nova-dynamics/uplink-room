# T3 Code approval receipt boundaries

Status: Uplink Room exposes T3 Code acceptance. Harness receipt is not implemented by the current upstream contract.

## Current result

For negotiated T3 approval responses, Room correlates the machine, thread, prompt and unique answer attempt. Its API retains the existing `approvalAttempt.status: "delivered"` for compatibility and pairs it with `receiptScope: "t3_code"`. This confirms T3 Code accepted and queued the answer. It does not prove the harness received it, applied the decision or resumed work. A prompt disappearing is not receipt evidence either.

Why this boundary exists:

- [The pinned T3 dispatch contract](https://github.com/pingdotgg/t3code/blob/9e85538535c8553901351112ab02dd1dd62db5ee/packages/contracts/src/orchestrationV2.ts#L3664-L3667) returns a sequence, not a receipt for the downstream effect. The [public runtime-request projection](https://github.com/pingdotgg/t3code/blob/9e85538535c8553901351112ab02dd1dd62db5ee/packages/contracts/src/orchestrationV2.ts#L1205-L1230) can say resolved when the command has queued the provider work.
- The [effect worker](https://github.com/pingdotgg/t3code/blob/9e85538535c8553901351112ab02dd1dd62db5ee/apps/server/src/orchestration-v2/EffectWorker.ts#L389-L430) does the downstream work later. Its failure-only, generic timeline item contains a request ID in an implementation-specific item name, not a validated public attempt ID. Do not match its title, text, ID prefix or the run's Working state to infer what happened to an answer attempt.

- In the pinned [Codex adapter](https://github.com/pingdotgg/t3code/blob/9e85538535c8553901351112ab02dd1dd62db5ee/apps/server/src/orchestration-v2/Adapters/CodexAdapterV2.ts#L7748-L7785) and [Claude adapter](https://github.com/pingdotgg/t3code/blob/9e85538535c8553901351112ab02dd1dd62db5ee/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts#L11620-L11652), the provider callback can return as soon as it resolves a local deferred decision. Even an internal worker success is not a transport write or a harness receipt for those adapters.

## Upstream contract needed for a stronger receipt

Expose a versioned, typed receipt keyed by the submitted command, thread and normalized approval request. Preserve it across process restart and make it readable after stream reconnect with the same thread authorization as the request. Keep unrelated requests and native references out of the response. Distinguish T3 intake, transport submission, harness receipt (only with positive provider evidence), and unknown. A proven refusal before submission is separate from failure after possible submission. A successful transport write alone is not a provider acknowledgment.

Room should negotiate that capability independently and match the result to its submitted command. An unverifiable or stale result must never unlock the same prompt for a competing answer. A deployment that only exposes T3 intake should behave exactly as it does now.

Acceptance cases: delay a provider response until after a second prompt appears; reconnect after an acknowledgment was sent but not read; duplicate a receipt; lose the transport reply after possible delivery; use a provider that acknowledges only writes; report on an older server without the capability. None may rebind or duplicate an approval decision.
