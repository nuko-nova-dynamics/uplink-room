------------------------- MODULE McpEventsDelivery -------------------------
(***************************************************************************)
(* SEP-3415 webhook delivery watermark and gap notification protocol       *)
(* (packages/backend/convex/mcpEvents.ts, mcpEventsNode.ts, ADR 0052).     *)
(*                                                                         *)
(* Models the exact Convex mutations and Node actions:                     *)
(*   - `recordDeliveryResult` (outcomes: "acked", "filtered",              *)
(*     "non_retryable" 413 immediate gap, and 410 / exhausted 5xx outage)  *)
(*   - `claimGap` + `sendGap` + `recordGapResult` (split into claiming a   *)
(*     gap snapshot and recording its HTTP delivery outcome so concurrent  *)
(*     deliveries can interleave while the webhook POST is in flight)      *)
(*                                                                         *)
(* Three protocol properties are verified:                                 *)
(*   1. WatermarkNeverPassesPending: `cursorSeq` only advances across      *)
(*      contiguously settled prefixes (`UseContiguousWatermark`).          *)
(*   2. NoStuckGapLock: once no `sendGap` action is queued or in flight,   *)
(*      `pendingGapNotifiedSeq` must be 0 so deferred gaps are never       *)
(*      permanently swallowed (`ReleaseOnDefer`).                          *)
(*   3. ImmediateGapProgress: an HTTP 413 abandonment on a reachable       *)
(*      receiver always delivers a signed gap once earlier pending         *)
(*      deliveries settle, even if they settle as "filtered" with no       *)
(*      subsequent "acked" delivery (`PersistImmediateGap`).               *)
(***************************************************************************)
EXTENDS Integers, FiniteSets

CONSTANTS
  MaxSeq,
  UseContiguousWatermark,  \* TRUE: contiguous settled prefix; FALSE: naive Max(cursorSeq, s)
  PersistImmediateGap,     \* TRUE: persist pendingGapImmediate across filtered settlements
  ReleaseOnDefer           \* TRUE: claimGap defer calls recordGapResult(..., delivered: false)

VARIABLES
  status,               \* [1..MaxSeq -> {"none", "pending", "acked", "abandoned", "filtered"}]
  cursorSeq,            \* 0..MaxSeq: persisted contiguous delivery watermark
  pendingGapSeq,        \* 0..MaxSeq: highest abandoned seq not yet covered by an acked gap
  pendingGapNotifiedSeq,\* 0..MaxSeq: highest pendingGapSeq for which sendGap has been scheduled
  pendingGapImmediate,  \* BOOLEAN: persisted 413 immediate-gap intent while blocked behind pending seq
  scheduledGapCount,    \* 0..MaxSeq: queued sendGap actions not yet claimed by claimGap
  inFlightGapAckSeq,    \* 0..MaxSeq: ackedGapSeq claimed by an in-flight HTTP sendGap POST (0 = none)
  inFlightGapCursor,    \* 0..MaxSeq: cursor snapshot claimed by that in-flight sendGap POST
  accessAllowed,        \* BOOLEAN: whether live channel/pair access currently allows claimGap -> send
  deliveredGapSeq,      \* 0..MaxSeq: highest gap watermark successfully delivered and acked
  immediateGoal,        \* 0..MaxSeq: highest 413-abandoned seq whose delivery had no outage/deferral
  hadGapDisruption      \* BOOLEAN: TRUE if outage, access restriction, or gap HTTP failure occurred

vars == <<status, cursorSeq, pendingGapSeq, pendingGapNotifiedSeq, pendingGapImmediate,
          scheduledGapCount, inFlightGapAckSeq, inFlightGapCursor,
          accessAllowed, deliveredGapSeq, immediateGoal, hadGapDisruption>>

Seqs == 1..MaxSeq
Settled == {"acked", "abandoned", "filtered"}

Max2(a, b) == IF a >= b THEN a ELSE b

\* Highest k in 0..MaxSeq such that every delivery 1..k has settled.
ContiguousWatermark(st) ==
  LET settledPrefixes == {k \in 0..MaxSeq : \A i \in 1..k : st[i] \in Settled}
  IN CHOOSE k \in settledPrefixes : \A j \in settledPrefixes : k >= j

NextWatermark(st, s) ==
  IF UseContiguousWatermark
  THEN Max2(cursorSeq, ContiguousWatermark(st))
  ELSE Max2(cursorSeq, s)

\* Matches claimGap's safeCursorSeq guard: never advance the gap cursor past any still-pending delivery.
SafeGapCursor(st, cur) ==
  LET pendingSeqs == {i \in Seqs : st[i] = "pending"}
  IN IF pendingSeqs = {}
     THEN cur
     ELSE LET minPending == CHOOSE p \in pendingSeqs : \A q \in pendingSeqs : p <= q
          IN IF cur < minPending THEN cur ELSE minPending - 1

Init ==
  /\ status = [s \in Seqs |-> "none"]
  /\ cursorSeq = 0
  /\ pendingGapSeq = 0
  /\ pendingGapNotifiedSeq = 0
  /\ pendingGapImmediate = FALSE
  /\ scheduledGapCount = 0
  /\ inFlightGapAckSeq = 0
  /\ inFlightGapCursor = 0
  /\ accessAllowed = TRUE
  /\ deliveredGapSeq = 0
  /\ immediateGoal = 0
  /\ hadGapDisruption = FALSE

\* Append the next monotonic event delivery row.
Enqueue(s) ==
  /\ s \in Seqs
  /\ status[s] = "none"
  /\ IF s = 1 THEN TRUE ELSE status[s - 1] # "none"
  /\ status' = [status EXCEPT ![s] = "pending"]
  /\ UNCHANGED <<cursorSeq, pendingGapSeq, pendingGapNotifiedSeq, pendingGapImmediate,
                 scheduledGapCount, inFlightGapAckSeq, inFlightGapCursor,
                 accessAllowed, deliveredGapSeq, immediateGoal, hadGapDisruption>>

\* recordDeliveryResult(outcome: "acked"): proves receiver is healthy, so schedule sendGap
\* whenever pendingGapSeq is covered by nextWatermark and not yet notified for this seq.
SettleAck(s) ==
  /\ s \in Seqs
  /\ status[s] = "pending"
  /\ LET nextStatus == [status EXCEPT ![s] = "acked"]
         nextCursor == NextWatermark(nextStatus, s)
         shouldSendGap ==
           /\ pendingGapSeq > 0
           /\ nextCursor >= pendingGapSeq
           /\ pendingGapNotifiedSeq # pendingGapSeq
     IN
       /\ status' = nextStatus
       /\ cursorSeq' = nextCursor
       /\ pendingGapNotifiedSeq' = IF shouldSendGap THEN pendingGapSeq ELSE pendingGapNotifiedSeq
       /\ scheduledGapCount' =
            IF shouldSendGap /\ scheduledGapCount < MaxSeq
            THEN scheduledGapCount + 1
            ELSE scheduledGapCount
       /\ UNCHANGED <<pendingGapSeq, pendingGapImmediate, inFlightGapAckSeq, inFlightGapCursor,
                      accessAllowed, deliveredGapSeq, immediateGoal, hadGapDisruption>>

\* recordDeliveryResult(outcome: "filtered"): dropped before send. If a persisted HTTP 413
\* immediate gap was waiting for the watermark to catch up, schedule sendGap now.
SettleFiltered(s) ==
  /\ s \in Seqs
  /\ status[s] = "pending"
  /\ LET nextStatus == [status EXCEPT ![s] = "filtered"]
         nextCursor == NextWatermark(nextStatus, s)
         shouldSendImmediateGap ==
           /\ PersistImmediateGap
           /\ pendingGapImmediate
           /\ pendingGapSeq > 0
           /\ nextCursor >= pendingGapSeq
           /\ pendingGapNotifiedSeq # pendingGapSeq
     IN
       /\ status' = nextStatus
       /\ cursorSeq' = nextCursor
       /\ pendingGapNotifiedSeq' =
            IF shouldSendImmediateGap THEN pendingGapSeq ELSE pendingGapNotifiedSeq
       /\ scheduledGapCount' =
            IF shouldSendImmediateGap /\ scheduledGapCount < MaxSeq
            THEN scheduledGapCount + 1
            ELSE scheduledGapCount
       /\ UNCHANGED <<pendingGapSeq, pendingGapImmediate, inFlightGapAckSeq, inFlightGapCursor,
                      accessAllowed, deliveredGapSeq, immediateGoal, hadGapDisruption>>

\* recordDeliveryResult(outcome: "non_retryable", immediateGap: true) for HTTP 413.
SettleAbandoned413(s) ==
  /\ s \in Seqs
  /\ status[s] = "pending"
  /\ LET nextStatus == [status EXCEPT ![s] = "abandoned"]
         nextGapSeq == Max2(pendingGapSeq, s)
         nextCursor == NextWatermark(nextStatus, s)
         nextGapImmediate == PersistImmediateGap \/ pendingGapImmediate
         sendImmediateGap ==
           /\ nextCursor >= nextGapSeq
           /\ pendingGapNotifiedSeq # nextGapSeq
     IN
       /\ status' = nextStatus
       /\ cursorSeq' = nextCursor
       /\ pendingGapSeq' = nextGapSeq
       /\ pendingGapImmediate' = nextGapImmediate
       /\ pendingGapNotifiedSeq' = IF sendImmediateGap THEN nextGapSeq ELSE pendingGapNotifiedSeq
       /\ scheduledGapCount' =
            IF sendImmediateGap /\ scheduledGapCount < MaxSeq
            THEN scheduledGapCount + 1
            ELSE scheduledGapCount
       /\ immediateGoal' = Max2(immediateGoal, s)
       /\ UNCHANGED <<inFlightGapAckSeq, inFlightGapCursor,
                      accessAllowed, deliveredGapSeq, hadGapDisruption>>

\* recordDeliveryResult(outcome: "non_retryable" | retries exhausted, immediateGap: false)
\* for HTTP 410 or 5xx outage: defer gap until receiver recovers on a later acked delivery.
SettleAbandonedOutage(s) ==
  /\ s \in Seqs
  /\ status[s] = "pending"
  /\ LET nextStatus == [status EXCEPT ![s] = "abandoned"]
         nextGapSeq == Max2(pendingGapSeq, s)
         nextCursor == NextWatermark(nextStatus, s)
         sendImmediateGap ==
           /\ PersistImmediateGap
           /\ pendingGapImmediate
           /\ nextCursor >= nextGapSeq
           /\ pendingGapNotifiedSeq # nextGapSeq
     IN
       /\ status' = nextStatus
       /\ cursorSeq' = nextCursor
       /\ pendingGapSeq' = nextGapSeq
       /\ pendingGapNotifiedSeq' = IF sendImmediateGap THEN nextGapSeq ELSE pendingGapNotifiedSeq
       /\ scheduledGapCount' =
            IF sendImmediateGap /\ scheduledGapCount < MaxSeq
            THEN scheduledGapCount + 1
            ELSE scheduledGapCount
       /\ hadGapDisruption' = TRUE
       /\ UNCHANGED <<pendingGapImmediate, inFlightGapAckSeq, inFlightGapCursor,
                      accessAllowed, deliveredGapSeq, immediateGoal>>

\* sendGap step 1 (claimGap -> "send"): dequeues a scheduled sendGap and captures ackedGapSeq
\* and safeCursorSeq before making the outbound webhook HTTP POST.
ClaimGapToSend ==
  /\ scheduledGapCount > 0
  /\ inFlightGapAckSeq = 0
  /\ accessAllowed
  /\ pendingGapSeq > 0
  /\ LET safeCur == SafeGapCursor(status, cursorSeq)
     IN
       /\ safeCur >= pendingGapSeq
       /\ scheduledGapCount' = scheduledGapCount - 1
       /\ inFlightGapAckSeq' = pendingGapSeq
       /\ inFlightGapCursor' = safeCur
       /\ UNCHANGED <<status, cursorSeq, pendingGapSeq, pendingGapNotifiedSeq,
                      pendingGapImmediate, accessAllowed, deliveredGapSeq,
                      immediateGoal, hadGapDisruption>>

\* sendGap step 1 (claimGap -> "skip"): an earlier sendGap already cleared pendingGapSeq.
ClaimGapAlreadyCleared ==
  /\ scheduledGapCount > 0
  /\ pendingGapSeq = 0
  /\ scheduledGapCount' = scheduledGapCount - 1
  /\ UNCHANGED <<status, cursorSeq, pendingGapSeq, pendingGapNotifiedSeq,
                 pendingGapImmediate, inFlightGapAckSeq, inFlightGapCursor,
                 accessAllowed, deliveredGapSeq, immediateGoal, hadGapDisruption>>

\* sendGap step 1 (claimGap -> "defer"): temporary access restriction or blocked watermark.
\* With ReleaseOnDefer = TRUE, sendGap calls recordGapResult(ackedGapSeq, delivered: false)
\* so pendingGapNotifiedSeq is cleared while pendingGapSeq is retained.
ClaimGapDeferred ==
  /\ scheduledGapCount > 0
  /\ pendingGapSeq > 0
  /\ (~accessAllowed \/ SafeGapCursor(status, cursorSeq) < pendingGapSeq)
  /\ scheduledGapCount' = scheduledGapCount - 1
  /\ pendingGapNotifiedSeq' =
       IF ReleaseOnDefer /\ pendingGapNotifiedSeq <= pendingGapSeq
       THEN 0
       ELSE pendingGapNotifiedSeq
  /\ hadGapDisruption' = TRUE
  /\ UNCHANGED <<status, cursorSeq, pendingGapSeq, pendingGapImmediate,
                 inFlightGapAckSeq, inFlightGapCursor, accessAllowed,
                 deliveredGapSeq, immediateGoal>>

\* sendGap step 2 (recordGapResult(..., delivered: true)): HTTP 2xx ack on gap webhook POST.
\* Clears pendingGapSeq/pendingGapImmediate only if no newer gap superseded ackedGapSeq, and
\* clears pendingGapNotifiedSeq only if no newer sendGap was scheduled for a higher seq.
FinishGapSuccess ==
  /\ inFlightGapAckSeq > 0
  /\ LET clearPending == pendingGapSeq > 0 /\ pendingGapSeq <= inFlightGapAckSeq
         clearNotified == pendingGapNotifiedSeq > 0 /\ pendingGapNotifiedSeq <= inFlightGapAckSeq
     IN
       /\ deliveredGapSeq' = Max2(deliveredGapSeq, inFlightGapCursor)
       /\ pendingGapSeq' = IF clearPending THEN 0 ELSE pendingGapSeq
       /\ pendingGapImmediate' = IF clearPending THEN FALSE ELSE pendingGapImmediate
       /\ pendingGapNotifiedSeq' = IF clearNotified THEN 0 ELSE pendingGapNotifiedSeq
       /\ inFlightGapAckSeq' = 0
       /\ inFlightGapCursor' = 0
       /\ UNCHANGED <<status, cursorSeq, scheduledGapCount, accessAllowed,
                      immediateGoal, hadGapDisruption>>

\* sendGap step 2 (recordGapResult(..., delivered: false)): transient HTTP 5xx / network error.
FinishGapFail ==
  /\ inFlightGapAckSeq > 0
  /\ LET clearNotified == pendingGapNotifiedSeq > 0 /\ pendingGapNotifiedSeq <= inFlightGapAckSeq
     IN
       /\ pendingGapNotifiedSeq' = IF clearNotified THEN 0 ELSE pendingGapNotifiedSeq
       /\ inFlightGapAckSeq' = 0
       /\ inFlightGapCursor' = 0
       /\ hadGapDisruption' = TRUE
       /\ UNCHANGED <<status, cursorSeq, pendingGapSeq, pendingGapImmediate,
                      scheduledGapCount, accessAllowed, deliveredGapSeq, immediateGoal>>

\* Temporary access restriction toggle (models channel visibility change and restoration).
RestrictAccess ==
  /\ accessAllowed
  /\ accessAllowed' = FALSE
  /\ hadGapDisruption' = TRUE
  /\ UNCHANGED <<status, cursorSeq, pendingGapSeq, pendingGapNotifiedSeq, pendingGapImmediate,
                 scheduledGapCount, inFlightGapAckSeq, inFlightGapCursor,
                 deliveredGapSeq, immediateGoal>>

RestoreAccess ==
  /\ ~accessAllowed
  /\ accessAllowed' = TRUE
  /\ UNCHANGED <<status, cursorSeq, pendingGapSeq, pendingGapNotifiedSeq, pendingGapImmediate,
                 scheduledGapCount, inFlightGapAckSeq, inFlightGapCursor,
                 deliveredGapSeq, immediateGoal, hadGapDisruption>>

Next ==
  \/ \E s \in Seqs :
       Enqueue(s) \/ SettleAck(s) \/ SettleFiltered(s) \/
       SettleAbandoned413(s) \/ SettleAbandonedOutage(s)
  \/ ClaimGapToSend
  \/ ClaimGapAlreadyCleared
  \/ ClaimGapDeferred
  \/ FinishGapSuccess
  \/ FinishGapFail
  \/ RestrictAccess
  \/ RestoreAccess

Spec ==
  Init
    /\ [][Next]_vars
    /\ WF_vars(ClaimGapToSend)
    /\ WF_vars(ClaimGapAlreadyCleared)
    /\ WF_vars(FinishGapSuccess)
    /\ WF_vars(RestoreAccess)
    /\ \A s \in Seqs : WF_vars(SettleFiltered(s))

TypeOK ==
  /\ status \in [Seqs -> {"none", "pending", "acked", "abandoned", "filtered"}]
  /\ cursorSeq \in 0..MaxSeq
  /\ pendingGapSeq \in 0..MaxSeq
  /\ pendingGapNotifiedSeq \in 0..MaxSeq
  /\ pendingGapImmediate \in BOOLEAN
  /\ scheduledGapCount \in 0..MaxSeq
  /\ inFlightGapAckSeq \in 0..MaxSeq
  /\ inFlightGapCursor \in 0..MaxSeq
  /\ accessAllowed \in BOOLEAN
  /\ deliveredGapSeq \in 0..MaxSeq
  /\ immediateGoal \in 0..MaxSeq
  /\ hadGapDisruption \in BOOLEAN

\* Safety 1: the delivery watermark NEVER passes a still-pending delivery.
WatermarkNeverPassesPending ==
  \A s \in Seqs : status[s] = "pending" => cursorSeq < s

\* Safety 2: any gap cursor being sent never exceeds cursorSeq or skips a pending delivery.
GapCursorSafe ==
  inFlightGapAckSeq > 0 =>
    /\ inFlightGapCursor >= inFlightGapAckSeq
    /\ inFlightGapCursor <= cursorSeq
    /\ \A s \in Seqs : status[s] = "pending" => inFlightGapCursor < s

\* Safety 3: once no sendGap action is queued or in flight, the in-flight marker must not remain stuck.
NoStuckGapLock ==
  (scheduledGapCount = 0 /\ inFlightGapAckSeq = 0) => pendingGapNotifiedSeq = 0

\* Liveness: on a healthy receiver with no outage or access deferral, an HTTP 413 abandonment
\* always results in a delivered gap once earlier deliveries settle (even via filtered only).
ImmediateGapProgress ==
  (immediateGoal > 0 /\ ~hadGapDisruption)
    ~> (deliveredGapSeq >= immediateGoal \/ hadGapDisruption)
=============================================================================
