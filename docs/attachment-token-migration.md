# Protecting team attachment download tokens (#229)

The message API sends stable download links for team-visible attachments, so
a digest-only write cannot reconstruct the existing URL for an authorized
message viewer. The compatible approach stores the SHA-256 lookup digest
and an AES-GCM envelope protected by a deployment-only key. The lookup never
opens the envelope. Existing URL paths, names, disposition policy and
private-channel and DM link authorization are unchanged.

## Controlled rollout (not automatic)

1. Deploy the additive compatibility version to an isolated test environment
   first. The old schema remains readable and legacy downloads continue to work.
2. Provision a unique, securely generated 32-byte lowercase-hex
   `ATTACHMENT_TOKEN_KEY_V1` in the deployment environment, with a recoverable
   copy in an approved secret store separate from database backups. Do not put
   it in the repo, a support message, a command log, or a database row. Do not
   replace or remove this key without an explicit rotation plan.
3. Verify a new upload through the ordinary message view and download. Verify a
   pre-existing URL also still works. In the isolated room, invoke the internal
   `messages:protectLegacyAttachmentTokens` mutation in bounded batches until
   it returns zero, then recheck both URLs and confirm no raw tokens remain.
   This mutation refuses to run without a valid key; it is not on a cron.
4. Repeat in the target environment only after owner approval of the rollout.
   An older binary cannot read migrated rows: after the first protected write,
   keep rollback on a version that understands both shapes. Treat old backups
   as containing legacy credentials until they expire under the backup policy.
5. After each deployment is verified and has no raw rows left, remove the
   compatibility write fallback in a follow-up. Otherwise an accidental key
   removal could bring legacy writes back.

No production key or migration is part of this change. The feature can be
activated when the owner can verify the isolated native runtime and approve
secret provisioning. This does not change revocation policy or the default feed.
