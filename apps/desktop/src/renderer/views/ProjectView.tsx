import { Component, useMemo, useState, type ReactNode } from "react";
import { usePaginatedQuery } from "convex/react";
import { Field, FieldDescription, FieldLabel } from "@ui-sdk/react/field";
import { Tabs, TabsList, TabsTab } from "@ui-sdk/react/tabs";
import { Toggle } from "@ui-sdk/react/toggle";
import { api, type Id, type TaskCard } from "../lib/api";
import { runLabel } from "../lib/format";
import { useNow } from "../components/useNow";
import { useAct, useRoomQuery, useSession } from "../lib/session";
import { STATE_META, type AnyState } from "../lib/states";
import { boardColumn, isClosedInRoom, isStopPending, offlineMachines, runClock, showRun, waitingNames } from "../lib/work";
import { Face, HarnessMark, MemberFace, StateIcon } from "../components/Faces";
import { Icon } from "../components/Icon";
import { Dialog } from "../components/Dialog";
import { Empty } from "../components/Empty";
import { FilesView } from "../components/files/FilesView";
import { NewTaskDialog } from "../components/NewWork";
import { RepoPicker } from "../components/RepoPicker";
import { Tip } from "../components/Tip";
import type { Nav } from "../Shell";
import { StartRunDialog } from "./TaskPanel";
import "./work.css";
import "../components/agentWork.css";
import "./project.css";

/** States a run doesn't leave: its machine being offline no longer changes what it shows. */
const FINISHED = new Set<string>(["done", "failed", "stopped"]);
const PROJECT_TASKS_PAGE = 25;

/**
 * A project's tasks as one list, in sections that come from run states, most urgent first (as the
 * Inbox and T3 Code's thread list read): what waits on someone, what's working, what hasn't started,
 * what's done. An empty section isn't shown.
 */
const COLUMNS: { key: TaskCard["column"]; label: string; dot: AnyState; rule: string }[] = [
  {
    key: "needs_someone",
    label: "Needs someone",
    dot: "waiting",
    rule: "Tasks move here when a run waits on someone or fails.",
  },
  {
    key: "working",
    label: "Working",
    dot: "working",
    rule: "Tasks move here while a run is working.",
  },
  {
    key: "not_started",
    label: "Not started",
    dot: "not_started",
    rule: "New tasks wait here until their first run.",
  },
  {
    key: "done",
    label: "Done",
    dot: "done",
    rule: "Tasks move here once every run is done or stopped, or once they're settled.",
  },
];

/**
 * A project's board, or with no `projectId` the board of tasks that belong to no project, so a task
 * made with "No project" can still be found before it has runs (the Inbox lists only tasks with runs).
 */
type ProjectViewProps = { projectId: Id<"projects"> | undefined; initialFileId?: Id<"files"> | undefined; nav: Nav };

export function ProjectView(props: ProjectViewProps) {
  const { teamId } = useSession();
  return <ProjectSurface key={JSON.stringify([teamId, props.projectId])} {...props} />;
}

function ProjectSurface({ projectId, initialFileId, nav }: ProjectViewProps) {
  const session = useSession();
  const projects = useRoomQuery(api.projects.list, {});
  const project = projects?.find((p) => p.projectId === projectId);
  const [tab, setTab] = useState<"board" | "files">(initialFileId ? "files" : "board");
  const showingBoard = tab === "board" || !projectId;
  const scope = projectId ? { projectId } : { unassigned: true as const };
  const [mine, setMine] = useState(false);
  const ownerFilter = mine ? { mine: true as const } : {};
  const [showHistory, setShowHistory] = useState(false);
  const [requestedMore, setRequestedMore] = useState(false);
  // The oldest closed tasks must never fill the first page ahead of open work.
  const paged = usePaginatedQuery(
    api.tasks.boardPaged,
    showingBoard ? { teamId: session.teamId, ...scope, ...ownerFilter } : "skip",
    { initialNumItems: PROJECT_TASKS_PAGE },
  );
  const board = paged.results;
  const loading = paged.status === "LoadingFirstPage";
  const exhausted = paged.status === "Exhausted";
  // Presence affects the board, not the Files tab or its dialogs.
  const machines = useRoomQuery(api.machines.list, showingBoard ? {} : "skip");
  const offline = useMemo(() => offlineMachines(machines), [machines]);
  const presencePending = machines === undefined;
  const [creating, setCreating] = useState(false);
  const [editingRepos, setEditingRepos] = useState(false);
  // Only the dialog needs the live roster. Cards can offer Give from the session's members.
  const hasAgents = session.members.some((member) => member.kind === "agent" && member.agentId);
  const [giving, setGiving] = useState<TaskCard | null>(null);
  const name = projectId ? (project?.name ?? "Project") : "No project";
  const emptyBoard = projectId
    ? mine ? `No open tasks you own in ${name}.` : `No open tasks in ${name}.`
    : mine ? "No open tasks you own without a project." : "No open tasks without a project.";
  const head = (
    <>
      <h1 title={name}>{name}</h1>
      {projectId ? (
        <TabsList className="tabs" aria-label="Project">
          <TabsTab value="board">Tasks</TabsTab>
          <TabsTab value="files">Files</TabsTab>
        </TabsList>
      ) : (
        <span className="muted head-note">Tasks that belong to no project</span>
      )}
      <span className="grow" />
      {project ? (
        // Use icon buttons for the project channel and repositories, leaving room for
        // the labeled task filter and New task actions.
        <Tip label="Channel">
          <button
            className="btn icon"
            type="button"
            aria-label="Channel"
            onClick={() => nav.go({ name: "channel", channelId: project.channelId })}
          >
            <Icon name="hash" />
          </button>
        </Tip>
      ) : null}
      {projectId ? (
        <Tip
          label={
            project && project.repos.length > 0
              ? `Repositories (${project.repos.length})`
              : "Repositories"
          }
        >
          <button
            className="btn icon"
            type="button"
            aria-label="Repositories"
            onClick={() => setEditingRepos(true)}
          >
            <Icon name="layers" />
          </button>
        </Tip>
      ) : null}
      {showingBoard ? (
        <Toggle
          className={mine ? "btn" : "btn ghost"}
          pressed={mine}
          onPressedChange={(pressed) => {
            setMine(pressed);
            setRequestedMore(false);
          }}
        >
          My tasks
        </Toggle>
      ) : null}
      <button className="btn primary" type="button" onClick={() => setCreating(true)}>
        <Icon name="plus" /> <span>New task</span>
      </button>
    </>
  );

  return (
    <>
      {projectId ? (
        // The tabs' root is the header, so it stays the view's direct child; the board or the
        // files below show the chosen tab.
        <Tabs
          render={<header className="main-head work-head work-ui" />}
          value={tab}
          onValueChange={(next) => {
            if (next === "files") setRequestedMore(false);
            setTab(next === "files" ? "files" : "board");
          }}
        >
          {head}
        </Tabs>
      ) : (
        <header className="main-head work-head work-ui">{head}</header>
      )}

      <div className="main-body">
        {showingBoard ? (
          loading ? (
            <div className="loading-stage" role="status">
              Loading tasks…
            </div>
          ) : (
            <div className="board-wrap work-ui">
              <div className="project-board-tools">
                <button
                  className="btn"
                  type="button"
                  aria-expanded={showHistory}
                  onClick={() => setShowHistory((visible) => !visible)}
                >
                  {showHistory ? "Hide completed history" : "Show completed history"}
                </button>
              </div>
              {board.length === 0 && exhausted && !showHistory ? (
                <Empty
                  size={44}
                  action={
                    <button className="btn primary" type="button" onClick={() => setCreating(true)}>
                      <Icon name="plus" /> <span>New task</span>
                    </button>
                  }
                >
                  {emptyBoard}
                </Empty>
              ) : null}
              <div className="board task-list">
                {COLUMNS.map((column) => {
                  const inColumn = board.filter((t) => boardColumn(t) === column.key);
                  // A task whose live runs are all on offline machines can't be acted on: it sits at
                  // the foot of its column under a quiet divider, out of the column's count, as the
                  // Inbox files it under Machine offline.
                  const away = (t: TaskCard) => {
                    const going = t.runs.filter(
                      (r) =>
                        r.state === "waiting" || r.state === "working" || r.state === "unknown",
                    );
                    return (
                      going.length > 0 &&
                      going.every((r) => r.machine && offline.has(r.machine.machineId))
                    );
                  };
                  const showingHistory = column.key === "done" && showHistory;
                  if (inColumn.length === 0 && !showingHistory) return null;
                  const tasks = inColumn.filter((t) => !away(t));
                  const offlineTasks = inColumn.filter(away);
                  return (
                    <section key={column.key} className="column" aria-label={column.label}>
                      <div className="column-head project-column-head" title={column.rule}>
                        <StateIcon state={column.dot} still />
                        <b>{column.label}</b>
                        {tasks.length > 0 ? <span className="badge">{tasks.length}</span> : null}
                      </div>
                      {tasks.map((task) => (
                        <TaskCardView
                          key={task.taskId}
                          task={task}
                          me={session.me.memberId}
                          offline={offline}
                          presencePending={presencePending}
                          onOpen={() => nav.openTask(task.taskId)}
                          onGive={
                            hasAgents && task.closedAt === undefined
                              ? () => setGiving(task)
                              : undefined
                          }
                          members={session.members}
                        />
                      ))}
                      {offlineTasks.length > 0 ? (
                        <>
                          <p className="column-divider">
                            <Icon name="offline" size={14} /> Machine offline: {offlineTasks.length}
                          </p>
                          {offlineTasks.map((task) => (
                            <TaskCardView
                              key={task.taskId}
                              task={task}
                              me={session.me.memberId}
                              offline={offline}
                              presencePending={presencePending}
                              underDivider
                              onOpen={() => nav.openTask(task.taskId)}
                              onGive={
                                hasAgents && task.closedAt === undefined
                                  ? () => setGiving(task)
                                  : undefined
                              }
                              members={session.members}
                            />
                          ))}
                        </>
                      ) : null}
                      {showingHistory ? (
                        <div className="project-task-history" role="group" aria-label="Completed history">
                          <p className="column-divider">Completed history</p>
                          <CompletedHistoryBoundary key={JSON.stringify([session.teamId, projectId, mine])}>
                            <CompletedHistory
                              projectId={projectId}
                              mine={mine}
                              offline={offline}
                              presencePending={presencePending}
                              nav={nav}
                            />
                          </CompletedHistoryBoundary>
                        </div>
                      ) : null}
                    </section>
                  );
                })}
              </div>
              <TaskPageControl
                page={paged}
                requested={requestedMore}
                onRequest={() => setRequestedMore(true)}
              />
            </div>
          )
        ) : (
          <FilesView projectId={projectId} initialFileId={initialFileId} />
        )}
      </div>

      {creating ? (
        <NewTaskDialog
          projectId={projectId}
          onClose={() => setCreating(false)}
          onCreated={(taskId) => {
            setCreating(false);
            nav.openTask(taskId);
          }}
        />
      ) : null}
      {giving ? (
        <StartRunDialog
          taskId={giving.taskId}
          projectId={giving.projectId}
          toAgent
          onClose={() => setGiving(null)}
          nav={nav}
        />
      ) : null}
      {editingRepos && project ? (
        <ReposDialog
          projectId={project.projectId}
          repos={project.repos}
          onClose={() => setEditingRepos(false)}
        />
      ) : null}
    </>
  );
}

/** History is optional: a broken history page must not replace the open project board. */
class CompletedHistoryBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  override state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  override render() {
    if (!this.state.failed) return this.props.children;
    return (
      <>
        <p className="muted" role="alert">Couldn't load completed tasks.</p>
        <button className="btn" type="button" onClick={() => this.setState({ failed: false })}>
          Retry completed history
        </button>
      </>
    );
  }
}

function CompletedHistory({
  projectId,
  mine,
  offline,
  presencePending,
  nav,
}: {
  projectId: Id<"projects"> | undefined;
  mine: boolean;
  offline: ReturnType<typeof offlineMachines>;
  presencePending: boolean;
  nav: Nav;
}) {
  const session = useSession();
  const scope = projectId ? { projectId } : { unassigned: true as const };
  const [requested, setRequested] = useState(false);
  const history = usePaginatedQuery(
    api.tasks.boardPaged,
    { teamId: session.teamId, ...scope, ...(mine ? { mine: true } : {}), closedOnly: true },
    { initialNumItems: PROJECT_TASKS_PAGE },
  );
  return (
    <>
      {history.status === "LoadingFirstPage" ? (
        <p className="muted" role="status">Loading completed tasks…</p>
      ) : history.status === "Exhausted" && history.results.length === 0 ? (
        <p className="muted">
          {mine ? "No completed tasks you own in history." : "No completed tasks in history."}
        </p>
      ) : null}
      {history.results.map((task) => (
        <TaskCardView
          key={task.taskId}
          task={task}
          me={session.me.memberId}
          offline={offline}
          presencePending={presencePending}
          onOpen={() => nav.openTask(task.taskId)}
          onGive={undefined}
          members={session.members}
        />
      ))}
      <TaskPageControl page={history} requested={requested} onRequest={() => setRequested(true)} history />
    </>
  );
}

function TaskPageControl({
  page,
  requested,
  onRequest,
  history = false,
}: {
  page: {
    status: "LoadingFirstPage" | "CanLoadMore" | "LoadingMore" | "Exhausted";
    results: TaskCard[];
    loadMore: (numItems: number) => void;
  };
  requested: boolean;
  onRequest: () => void;
  history?: boolean;
}) {
  const exhausted = page.status === "Exhausted";
  const canLoadMore = page.status === "CanLoadMore";
  const showButton = !exhausted || requested;
  // The Done column's badge counts only open cards; history has its own count.
  if (page.status === "LoadingFirstPage" || (!showButton && (!history || !page.results.length))) return null;
  const noun = history ? "completed task" : "task";
  return (
    <div className="project-task-pages">
      <span className="muted" role="status">
        {page.status === "LoadingMore"
          ? `Loading more ${noun}s…`
          : `${page.results.length} ${noun}${page.results.length === 1 ? "" : "s"} shown`}
      </span>
      {/* Keep the control in place when the last page arrives so focus isn't lost. */}
      {showButton ? (
        <button
          className="btn"
          type="button"
          aria-disabled={!canLoadMore}
          data-disabled={!canLoadMore ? "" : undefined}
          onClick={() => {
            if (!canLoadMore) return;
            onRequest();
            page.loadMore(PROJECT_TASKS_PAGE);
          }}
        >
          {exhausted ? `All ${noun}s loaded` : `Load more ${noun}s`}
        </button>
      ) : null}
    </div>
  );
}

function TaskCardView({
  task,
  me,
  offline,
  presencePending,
  underDivider = false,
  onOpen,
  onGive,
  members,
}: {
  task: TaskCard;
  me: string;
  offline: Set<string>;
  presencePending: boolean;
  /** The card sits under its column's "Machine offline" divider, which already says so. */
  underDivider?: boolean;
  onOpen: () => void;
  /** Opens Give to an agent for this task; unset on a closed task or with no agent in the team. */
  onGive: (() => void) | undefined;
  members: ReturnType<typeof useSession>["members"];
}) {
  const closed = task.closedAt !== undefined;
  // While the list reloads, keep the task openable without treating an unknown machine as online.
  const checking = (run: TaskCard["runs"][number]) =>
    presencePending && Boolean(run.machine) && !FINISHED.has(run.state);
  const failed = task.runs.filter((r) => r.state === "failed").length;
  const working = task.runs.find(
    (r) => r.state === "working" && !isStopPending(r) && !checking(r) && !(r.machine && offline.has(r.machine.machineId)),
  );
  // Stopped runs fold into one "+N stopped" chip once there's more than one, so live and finished
  // work stays readable; a kept run always shows.
  const stopped = task.runs.filter((r) => r.state === "stopped" && !isClosedInRoom(r) && r.runId !== task.keptRunId);
  const fold = stopped.length > 1;
  const chipRuns = fold ? task.runs.filter((r) => !stopped.includes(r)) : task.runs;
  const folded = fold ? stopped.length : 0;
  // An offline machine matters only to a run that is still going; a finished run shows its result.
  const away = (run: TaskCard["runs"][number]) =>
    Boolean(run.machine && offline.has(run.machine.machineId)) && !FINISHED.has(run.state);
  const shownOf = (run: TaskCard["runs"][number]) =>
    checking(run) ? { label: "Checking machine status…", glyph: undefined } : showRun(run, 0, away(run));
  // Only a run someone can answer waits on them: one whose machine is offline waits quietly.
  const answerable = task.runs.filter(
    (r) => r.state === "waiting" && !isStopPending(r) && !checking(r) && !(r.machine && offline.has(r.machine.machineId)),
  );
  const waitingOn = [
    ...new Set(
      answerable
        .map((r) => r.driver)
        .filter((d): d is NonNullable<typeof d> => Boolean(d))
        .map((d) => (d.memberId === me ? "you" : d.name)),
    ),
  ];
  const offlineWaiting =
    answerable.length === 0
      ? task.runs.find(
          (r) => r.state === "waiting" && !isStopPending(r) && r.machine && offline.has(r.machine.machineId),
        )?.machine?.name
      : undefined;
  return (
    <div className={`card-wrap ${onGive ? "giveable" : ""}`}>
      <button
        className={`card task-card work-ui ${closed ? "closed" : ""}`}
        type="button"
        onClick={onOpen}
      >
        <span className="t">{task.title}</span>
        {/* Your own tasks need no owner line; a teammate's names them. */}
        {task.owner.memberId === me ? null : (
          <span className="meta">
            <MemberFace member={task.owner} members={members} size={20} />
            <span className="truncate">{task.owner.name}</span>
          </span>
        )}
        {closed ? (
          // Closing is final for the task; the chips still show what happened to its runs.
          <span className="card-note muted">
            <Icon name="check" size={14} /> Closed
          </span>
        ) : waitingOn.length > 0 ? (
          // One line of text that wraps as a sentence, so the machine name is never the part cut off.
          <span className="card-note wrap">
            {/* Amber only when you are one of them; a wait on others is theirs to answer. */}
            <span className={waitingOn.includes("you") ? "amber-text" : "muted"}>
              Waiting on {waitingNames(waitingOn)}
            </span>
          </span>
        ) : offlineWaiting ? (
          <span className="card-note wrap muted">Waiting, {offlineWaiting} offline</span>
        ) : task.settled ? (
          // Put away: its failed runs are still on its chips, but nobody needs to look at it now.
          <span className="card-note muted">
            <Icon name="check" size={14} /> Settled
          </span>
        ) : failed > 0 && task.state === "failed" ? (
          <span className="card-note state-failed">
            <StateIcon state="failed" size={14} />
            {failed === task.runs.length
              ? failed === 1
                ? "The run failed"
                : "Every run failed"
              : `${failed} of ${task.runs.length} runs failed`}
          </span>
        ) : working ? (
          <WorkingRunNote run={working} />
        ) : task.runs.some(checking) ? (
          <span className="card-note muted">Checking machine status…</span>
        ) : null}
        {task.runs.length > 0 ? (
          <span className="run-chips">
            {chipRuns.map((run) => (
              <span
                key={run.runId}
                className={`run-chip ${task.keptRunId === run.runId ? "kept" : ""}`}
                title={`${runLabel(run)}${run.machine ? ` on ${run.machine.name}` : ""}: ${shownOf(run).label}${task.keptRunId === run.runId ? ", kept" : ""}`}
              >
                {run.driver?.kind === "agent" ? (
                  <MemberFace member={run.driver} members={members} state={checking(run) ? "idle" : run.state} size={18} />
                ) : (
                  <HarnessMark
                    harness={run.harness}
                    state={checking(run) ? "idle" : run.state === "unknown" ? "working" : run.state}
                  />
                )}
                {/* The run's own state shape; nobody can answer a run on an offline machine, so its
                  icon isn't amber. An agent's run carries the agent's name. */}
                <StateIcon
                  state={checking(run) || away(run) || isStopPending(run) ? "unknown" : run.state}
                  glyph={
                    shownOf(run).glyph === "live"
                      ? "live"
                      : away(run)
                        ? STATE_META[run.state].icon
                        : undefined
                  }
                  size={14}
                  still
                  label={shownOf(run).label}
                />
                <span className="truncate">
                  {run.driver?.kind === "agent" ? run.driver.name : runLabel(run)}
                </span>
                {/* Once per card: under the divider the divider says it, and the card's note too. */}
                {away(run) && !underDivider ? (
                  <Icon
                    name="offline"
                    size={14}
                    className="chip-offline"
                    aria-label="Machine offline"
                  />
                ) : null}
              </span>
            ))}
            {folded > 0 ? (
              <span
                className="run-chip folded"
                title={`${folded} stopped run${folded === 1 ? "" : "s"}`}
              >
                <StateIcon state="stopped" size={14} />
                <span>+{folded} stopped</span>
              </span>
            ) : null}
          </span>
        ) : null}
      </button>
      {/* A sibling of the card, not inside it: a button can't hold another. */}
      {onGive ? (
        <Tip label="Give to an agent">
          <button
            className="icon-btn card-give"
            type="button"
            aria-label="Give to an agent"
            onClick={onGive}
          >
            <Icon name="send" size={14} />
          </button>
        </Tip>
      ) : null}
    </div>
  );
}

/** Only a visible working note needs a clock; the rest of the card doesn't tick. */
function WorkingRunNote({ run }: { run: TaskCard["runs"][number] }) {
  const now = useNow();
  return (
    <span className="card-note muted">
      <span className="task-working-line">
        <span>
          Working <span className="mono">{runClock(run.startedAt, now)}</span>
        </span>
      </span>
      {run.machine ? (
        <>
          {" "}
          on <span className="mono machine-name card-machine">{run.machine.name}</span>
        </>
      ) : null}
    </span>
  );
}

function ReposDialog({
  projectId,
  repos,
  onClose,
}: {
  projectId: Id<"projects">;
  repos: string[];
  onClose: () => void;
}) {
  const setRepos = useAct(api.projects.setRepos, { success: "Repos saved" });
  const [list, setList] = useState(repos);
  return (
    <Dialog
      title="Repos this project touches"
      onClose={onClose}
      footer={
        <>
          <button className="btn" type="button" onClick={onClose}>
            Cancel
          </button>
          <button
            className="btn primary"
            type="button"
            onClick={async () => {
              if ((await setRepos({ projectId, repos: list })) !== undefined) onClose();
            }}
          >
            Save repos
          </button>
        </>
      }
    >
      <Field className="field project-repos">
        <FieldLabel className="label">Repos</FieldLabel>
        <RepoPicker inputId="repos" repos={list} onChange={setList} />
        <FieldDescription className="hint">
          New runs offer these repos, and unfiled runs in them are suggested for this project.
        </FieldDescription>
      </Field>
    </Dialog>
  );
}

export { Face };
