import "../components/agentWork.css";
/**
 * A drawer for one run: one that has no task, terminal or Space to open (a T3 Code thread started
 * straight in T3 Code, or a run sent to an A2A agent by a channel mention, ADR 0012), or a live run
 * opened from its mention in chat (ADR 0026). It shows what the room knows about the run, lets you
 * file it under a task, answer it or stop it, and for a live run, its messages (RunMessages).
 */
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { repoKey } from "@uplink-room/backend/repos";
import { Button } from "@ui-sdk/react/button";
import { DialogClose } from "@ui-sdk/react/dialog";
import { api, type Id } from "../lib/api";
import { harnessLabel, runLabel } from "../lib/format";
import { useAct, useRoomQuery, useSession } from "../lib/session";
import { answerDetail, answerLocked, answerState, failText, isStopPending, offlineMachines, showRun, stopStatusDetail } from "../lib/work";
import { T3PairingNote } from "../components/T3PairingNote";
import { MemberFace, StateIcon } from "../components/Faces";
import { Icon } from "../components/Icon";
import { Cmd } from "../components/Cmd";
import { useNow } from "../components/useNow";
import { A2ARunActions, A2ARunDetails } from "../components/A2ARun";
import { RunMessages } from "../components/RunMessages";
import { JoinedNote } from "../components/JoinedNote";
import { Tip } from "../components/Tip";
import { WorkDrawer as Drawer } from "./TaskPanel";
import { FileDialog } from "./Unfiled";
import { track } from "../lib/analytics";
import type { Nav } from "../Shell";
import "./work.css";

export function RunPanel({
  runId,
  onClose,
  nav,
  onOpenRun,
  onOpenPlace,
}: {
  runId: Id<"runs">;
  onClose: () => void;
  nav: Nav;
  /** Opens another run: where a reply after the agent finished went (ADR 0024). */
  onOpenRun?: (runId: Id<"runs">) => void;
  /** Opens the chat place an agent's run came from. */
  onOpenPlace?: (place: {
    channelId: Id<"channels">;
    messageId?: Id<"messages"> | undefined;
  }) => void;
}) {
  const session = useSession();
  const run = useRoomQuery(api.runs.get, { runId });
  // Suggest projects from this run's repo without watching the room-wide unfiled list.
  const repo = run?.taskId ? undefined : run?.repo;
  const projects = useRoomQuery(api.projects.list, repo ? {} : "skip");
  const suggestedProjects = useMemo(() => {
    if (!repo) return [];
    const key = repoKey(repo);
    return (projects ?? [])
      .filter((project) => project.repos.some((listed) => repoKey(listed) === key))
      .map(({ projectId, name }) => ({ projectId, name }));
  }, [projects, repo]);
  const finished =
    run && (run.state === "done" || run.state === "failed" || run.state === "stopped");
  // A finished run doesn't show machine presence, but its T3 thread can still need pairing.
  const machines = useRoomQuery(
    api.machines.list,
    run?.machine && (!finished || run.threadRef) ? {} : "skip",
  );
  const offline = offlineMachines(machines);
  // A new watch can still be loading when the run starts waiting. Unknown isn't online.
  const machinePresencePending = Boolean(run?.machine && machines === undefined);
  const file = useAct(api.runs.file, { success: "Filed" });
  const stop = useAct(api.runs.stop, {
    success: run?.threadRef && run.machine ? "Stop requested" : "Run stopped",
  });
  const answer = useAct(api.inbox.answer);
  // A live run can be messaged (ADR 0026): how it hears, who may, and what it was sent.
  // Skip the room-wide watch when this row cannot be live. Done and Failed can still be
  // addressable between turns; the backend knows whether their terminal or thread is open.
  const couldBeLive = Boolean(
    run?.driver && !isStopPending(run) && run.harness !== "a2a" && !run.a2a && run.state !== "stopped" &&
      (run.joined ? run.endedAt === undefined : run.terminalId !== undefined || run.threadRef !== undefined),
  );
  const live = useRoomQuery(api.runs.live, couldBeLive ? {} : "skip")?.find((r) => r.runId === runId);
  const inbox = useRoomQuery(api.runs.inbox, live ? { runId } : "skip");
  const setHears = useAct(api.runs.setHears);
  const openDirect = useAct(api.channels.openDirect);
  const [filing, setFiling] = useState(false);
  // A dispatched mutation may finish after close. Only its original drawer may close or navigate.
  const mounted = useRef(false);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const closeAfterFiling = () => {
    if (mounted.current) onClose();
  };
  const now = useNow(1000, Boolean(run));

  const me = session.me.memberId;
  const suggestion = suggestedProjects[0];
  const title = run ? (run.title ?? `${runLabel(run)} run`) : "Run";
  const why = run?.state === "failed" && !run.a2a ? failText(run.failReason) : undefined;
  const stopDetail = run ? stopStatusDetail(run) : undefined;
  const canAnswer = Boolean(run && (session.isAdmin || run.driver?.memberId === me));
  const machineOffline = Boolean(run?.machine && offline.has(run.machine.machineId));
  const delivery = run ? answerState(run, now) : "none";
  const deliveryDetail = answerDetail(delivery);
  // The exact prompt is what the buttons submit. A new approval can arrive before the
  // mutation for the previous one returns, including in the same millisecond.
  const promptId = run?.prompt?.promptId ?? "";
  const answerKey = `${runId}:${promptId}`;
  const out = useRef(new Set<string>());
  const [answersOut, setAnswersOut] = useState<ReadonlySet<string>>(() => new Set());
  const answering = answersOut.has(answerKey);
  const answerRun = async (value: "allow" | "deny") => {
    if (out.current.has(answerKey) || machinePresencePending || machineOffline || answerLocked(delivery)) return;
    out.current.add(answerKey);
    setAnswersOut(new Set(out.current));
    try {
      const done = await answer({ runId, answer: value, promptId });
      if (done !== undefined) track("approval_answered", { answer: value, from: "inbox" });
    } finally {
      out.current.delete(answerKey);
      setAnswersOut(new Set(out.current));
    }
  };
  // A thread's machine whose T3 Code pairing broke: say why the run reads Unknown, and what fixes it.
  const machineRow = run?.threadRef
    ? machines?.find((m) => m.machineId === run.machine?.machineId)
    : undefined;

  return (
    <Drawer className="drawer work-ui run-panel" label="Run" onClose={onClose}>
      <div className="drawer-head">
        <h1 className="drawer-title" title={title}>
          {title}
        </h1>
        <Tip label="Close run">
          <DialogClose className="btn icon" aria-label="Close run">
            <Icon name="close" />
          </DialogClose>
        </Tip>
      </div>
      {run ? (
        <div className="drawer-body">
          <div className="task-facts">
            <div className="task-state">
              {(() => {
                const shown = showRun(
                  run,
                  now,
                  Boolean(run.machine && offline.has(run.machine.machineId)),
                );
                return (
                  <>
                    <StateIcon state={shown.icon} glyph={shown.glyph} label={shown.label} />
                    <span className={`state-${shown.icon}`}>{shown.label}</span>
                    {shown.time ? <span className="mono muted">{shown.time}</span> : null}
                  </>
                );
              })()}
              {run.taskId ? null : <span className="tag">Unfiled</span>}
            </div>
            <div className="task-fact">
              <span>{run.a2a ? "Agent" : "Coding tool"}</span>
              <span className="task-fact-value">
                {run.a2a
                  ? run.a2a.agent.name
                  : run.threadRef
                    ? `${harnessLabel(run.harness)} in a T3 Code thread`
                    : run.joined
                      ? `${harnessLabel(run.harness)}, joined by itself`
                      : harnessLabel(run.harness)}
              </span>
            </div>
            {live ? (
              <div className="task-fact">
                <span>Name</span>
                <span className="task-fact-value" title={`Mention it as @${live.label}`}>
                  {live.label}
                </span>
              </div>
            ) : null}
            {run.machine ? (
              <div className="task-fact">
                <span>Machine</span>
                <span className="task-fact-value mono">{run.machine.name}</span>
              </div>
            ) : null}
            {run.repo ? (
              <div className="task-fact">
                <span>Repo</span>
                <span className="task-fact-value">{run.repo}</span>
              </div>
            ) : null}
            <div className="task-fact">
              <span>In control</span>
              <span className="task-fact-value">
                {run.driver ? (
                  <>
                    <MemberFace member={run.driver} members={session.members} size={20} />
                    {run.driver.memberId === me ? `${run.driver.name} (you)` : run.driver.name}
                  </>
                ) : (
                  "Nobody"
                )}
              </span>
            </div>
          </div>

          {!isStopPending(run) && run.state === "waiting" && run.prompt ? (
            <div className="prompt-box">
              <div>
                {run.prompt.action ? (
                  <>
                    {run.prompt.text.replace(run.prompt.action, "").trim() || "Wants to run"}{" "}
                    <Cmd text={run.prompt.action} />
                  </>
                ) : (
                  run.prompt.text
                )}
              </div>
              {run.prompt.kind !== "approval" || run.a2a ? null : deliveryDetail && answerLocked(delivery) ? (
                <span className="hint" role="status">{deliveryDetail}</span>
              ) : !canAnswer ? null : machinePresencePending ? (
                <span className="hint">Checking whether {run.machine?.name ?? "its machine"} is online…</span>
              ) : machineOffline ? (
                <span className="hint">
                  {run.machine?.name ?? "Its machine"} is offline, so an answer can't reach it.
                </span>
              ) : delivery === "sending" && run.lastAnswer ? (
                <span className="hint">
                  {run.lastAnswer.by.memberId === me ? "You" : run.lastAnswer.by.name}{" "}
                  {run.lastAnswer.answer === "allow" ? "allowed" : "denied"} it. Waiting for{" "}
                  {run.machine?.name ?? "the machine"} to go on.
                </span>
              ) : (
                <>
                  {deliveryDetail ? (
                    <span className="hint state-failed" role="status">{deliveryDetail}</span>
                  ) : null}
                  <div className="row-flex" key={answerKey}>
                    <Button
                      className="btn primary"
                      disabled={answering}
                      onClick={() => answerRun("allow")}
                    >
                      <span className="control-label">Allow</span>
                    </Button>
                    <Button
                      className="btn"
                      disabled={answering}
                      onClick={() => answerRun("deny")}
                    >
                      <span className="control-label">Deny</span>
                    </Button>
                  </div>
                </>
              )}
            </div>
          ) : null}
          {why ? <div className="run-fail">{why}</div> : null}
          {stopDetail ? <p className="hint">{stopDetail}</p> : null}
          {run.joined ? <JoinedNote finished={Boolean(finished)} /> : null}
          {/* Opened from a run's mention in chat: where it works. */}
          {run.terminalId || (run.taskId && !run.a2a) ? (
            <div className="run-card-actions">
              {run.terminalId ? (
                <button
                  className="btn"
                  type="button"
                  onClick={() => nav.openTerminal(run.terminalId!)}
                >
                  <Icon name="terminal" />
                  <span className="control-label"> Open terminal</span>
                </button>
              ) : null}
              {run.taskId ? (
                <button className="btn" type="button" onClick={() => nav.openTask(run.taskId!)}>
                  <Icon name="board" />
                  <span className="control-label"> Open task</span>
                </button>
              ) : null}
            </div>
          ) : null}
          {live ? (
            <RunMessages
              run={live}
              me={me}
              inbox={inbox}
              onSetHears={(hears) => void setHears({ runId, hears })}
              onMessage={async () => {
                const opened = await openDirect({ memberIds: [], runIds: [runId] });
                if (opened && mounted.current) nav.go({ name: "channel", channelId: opened.channelId });
              }}
            />
          ) : null}
          {machineRow ? (
            <T3PairingNote
              t3={machineRow.t3}
              machineName={machineRow.name}
              now={now}
              onlyNeedsYou
              withChip
            />
          ) : null}

          {run.a2a ? (
            <div className="run-card">
              <A2ARunDetails run={run} now={now} />
              <A2ARunActions run={run} onOpenRun={onOpenRun} onOpenPlace={onOpenPlace} />
            </div>
          ) : run.threadRef && !run.private ? (
            <div className="run-card-actions">
              <button className="btn primary" type="button" onClick={() => nav.openThread(runId)}>
                <Icon name="comment" />
                <span className="control-label"> Open thread</span>
              </button>
            </div>
          ) : null}

          {run.taskId ? null : (
            <div className="run-card-actions">
              {suggestion ? (
                <Button
                  className="btn primary"
                  type="button"
                  pendingAnnouncement="Filing run"
                  onClick={async () => {
                    const done = await file({
                      runId,
                      newTask: { title, projectId: suggestion.projectId },
                    });
                    if (done !== undefined) closeAfterFiling();
                  }}
                >
                  <span className="control-label">File in {suggestion.name}</span>
                </Button>
              ) : null}
              <button
                className={suggestion ? "btn" : "btn primary"}
                type="button"
                onClick={() => setFiling(true)}
              >
                <span className="control-label">File under a task…</span>
              </button>
              {!finished && !run.a2a && !machinePresencePending && !isStopPending(run) ? (
                <Tip
                  label={
                    run.threadRef && run.machine
                      ? machineOffline
                        ? "Marks the run closed in Room. Its machine hasn’t confirmed it stopped."
                        : "Asks the machine to stop this run."
                      : run.machine && offline.has(run.machine.machineId)
                        ? `${run.machine.name} is offline: the run is marked stopped here now, and the machine gets the stop when its bridge is back.`
                        : ""
                  }
                >
                  <Button
                    className="btn stop-run"
                    type="button"
                    pendingAnnouncement="Requesting stop"
                    onClick={async () => { await stop({ runId }); }}
                  >
                    <Icon name="stop" />
                    <span className="control-label">
                      {" "}
                      {run.machine && offline.has(run.machine.machineId) ? "Mark stopped" : "Stop"}
                    </span>
                  </Button>
                </Tip>
              ) : null}
            </div>
          )}
          {suggestion ? (
            <span className="hint">
              {suggestion.name} lists {run.repo}, so this run probably belongs there.
            </span>
          ) : null}
        </div>
      ) : null}
      {filing && run ? (
        <FileDialog
          run={{ ...run, suggestedProjects }}
          onClose={() => setFiling(false)}
          onFiled={closeAfterFiling}
        />
      ) : null}
    </Drawer>
  );
}
