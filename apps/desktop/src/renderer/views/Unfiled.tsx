import { useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { Button } from "@ui-sdk/react/button";
import { Field, FieldDescription, FieldLabel } from "@ui-sdk/react/field";
import { Input } from "@ui-sdk/react/input";
import { SegmentedControl, SegmentedControlItem } from "@ui-sdk/react/segmented-control";
import { Select, SelectTrigger, SelectValue } from "@ui-sdk/react/select";
import { api, type Id, type UnfiledRow } from "../lib/api";
import { ChoiceList, NO_PROJECT } from "../components/NewWork";
import { runLabel } from "../lib/format";
import { useAct, useRoomQuery, useSession, useSoftRoomQuery } from "../lib/session";
import { offlineMachines, showRun } from "../lib/work";
import { Face, HarnessMark, StateIcon } from "../components/Faces";
import { Icon } from "../components/Icon";
import { Dialog } from "../components/Dialog";
import { createRunCardClock, type RunCardClock } from "../components/useNow";
import type { Nav } from "../Shell";
import { Empty } from "../components/Empty";
import "./work.css";
import "../components/agentWork.css";
import "./shell.css";
import "./unfiled.css";
import "../components/files/controls.css";

export function Unfiled({ nav }: { nav: Nav }) {
  const runs = useRoomQuery(api.runs.unfiled, {});
  const me = useSession().me.memberId;
  const machines = useRoomQuery(api.machines.list, {});
  const offline = offlineMachines(machines);
  const file = useAct(api.runs.file, { success: "Filed" });
  const [filing, setFiling] = useState<UnfiledRow | null>(null);
  const [clock] = useState(createRunCardClock);

  return (
    <>
      <header className="main-head work-head work-ui">
        <h1>Unfiled</h1>
        <span className="muted head-note">
          Runs that aren't in a task yet, such as a thread started in T3 Code.
        </span>
      </header>
      <div className="main-body inbox-scroll unfiled-body">
        <div className="inbox unfiled-list work-ui">
          {runs === undefined ? null : runs.length === 0 ? (
            <Empty>Every run belongs to a task. Threads started outside a task show up here.</Empty>
          ) : (
            runs.map((run) => {
              const title = run.title ?? `${runLabel(run)} run`;
              const suggestion = run.suggestedProjects[0];
              return (
                <div key={run.runId} className="inbox-row unfiled-row">
                  {run.driver?.kind === "agent" ? (
                    <Face who={run.driver} state={run.state} />
                  ) : (
                    <HarnessMark
                      harness={run.harness}
                      state={run.state === "unknown" ? "working" : run.state}
                    />
                  )}
                  <div style={{ minWidth: 0 }}>
                    <div className="title">
                      <span className="t">{title}</span>
                    </div>
                    <div className="reason">
                      {runLabel(run)}
                      {run.machine ? (
                        <>
                          {" "}
                          on <span className="mono machine-name">{run.machine.name}</span>
                        </>
                      ) : null}
                      {run.repo ? (
                        <>
                          {" "}
                          in <span className="muted">{run.repo}</span>
                        </>
                      ) : null}
                    </div>
                    <div className="reason">
                      {run.driver
                        ? `Controlled by ${run.driver.memberId === me ? "you" : run.driver.name}`
                        : "Nobody is in control"}
                      {suggestion ? `. ${suggestion.name} lists this repo.` : ""}
                    </div>
                  </div>
                  <UnfiledRunStatus
                    run={run}
                    clock={clock}
                    machineOffline={Boolean(run.machine && offline.has(run.machine.machineId))}
                  />
                  <div className="unfiled-actions">
                    {suggestion ? (
                      <Button
                        className="btn file-suggest"
                        type="button"
                        pendingAnnouncement="Filing run"
                        onClick={() =>
                          file({
                            runId: run.runId,
                            newTask: { title, projectId: suggestion.projectId as Id<"projects"> },
                          })
                        }
                      >
                        <span className="unfiled-action-label">File in {suggestion.name}</span>
                      </Button>
                    ) : null}
                    <button className="btn" type="button" onClick={() => setFiling(run)}>
                      <span className="unfiled-action-label">File under a task…</span>
                    </button>
                    {/* A private run's terminal is not_found for you (ADR 0015): no link to it. */}
                    {run.terminalId && !run.private ? (
                      <button
                        className="btn ghost"
                        type="button"
                        onClick={() => nav.openTerminal(run.terminalId!)}
                      >
                        <Icon name="terminal" />{" "}
                        <span className="unfiled-action-label">Open terminal</span>
                      </button>
                    ) : null}
                  </div>
                </div>
              );
            })
          )}
        </div>
      </div>
      {filing ? <FileDialog run={filing} onClose={() => setFiling(null)} /> : null}
    </>
  );
}

/** A clock tick reaches the status alone, and only redraws it if the time it shows changed. */
function UnfiledRunStatus({ run, clock, machineOffline }: {
  run: UnfiledRow;
  clock: RunCardClock;
  machineOffline: boolean;
}) {
  const show = () => showRun(run, clock.read(), machineOffline);
  const time = useSyncExternalStore(clock.subscribe, () => show().time);
  const shown = show();
  return (
    <div className="right">
      <StateIcon state={shown.icon} glyph={shown.glyph} label={shown.label} />
      <span>
        {shown.label}{" "}
        {time ? <span className={shown.ticking ? "mono" : undefined}>{time}</span> : null}
      </span>
    </div>
  );
}

/** Files a run under an existing task or a new one. `onFiled` runs once it's filed. */
export function FileDialog({
  run,
  onClose,
  onFiled,
}: {
  run: Pick<UnfiledRow, "runId" | "title" | "harness" | "a2a" | "suggestedProjects" | "machine">;
  onClose: () => void;
  onFiled?: () => void;
}) {
  // Filing still applies to the original run. A picker that has closed or changed runs
  // must not close the current picker or navigate its parent when that write finishes.
  const generation = useRef(0);
  useLayoutEffect(() => () => { generation.current += 1; }, [run.runId]);
  const [mode, setMode] = useState<"existing" | "new">("existing");
  const tasks = useSoftRoomQuery(api.tasks.openChoices, mode === "existing" ? {} : "skip", null);
  const projects = useRoomQuery(api.projects.list, mode === "new" ? {} : "skip");
  const file = useAct(api.runs.file, { success: "Filed" });
  const [taskId, setTaskId] = useState<string>("");
  const [title, setTitle] = useState(run.title ?? `${runLabel(run)} run`);
  const [projectId, setProjectId] = useState<string>(run.suggestedProjects[0]?.projectId ?? "");
  const selectedTask = tasks?.find((task) => task.taskId === taskId);
  const taskChoices = (tasks ?? []).map((task) => ({
    value: task.taskId as string,
    label: task.title,
  }));
  const projectChoices = [
    { value: NO_PROJECT, label: "No project" },
    ...(projects ?? []).map((project) => ({
      value: project.projectId as string,
      label: project.name,
    })),
  ];

  // A preselected suggestion (or a user's earlier choice) may disappear while the picker is closed.
  const selectedProject = projectChoices.find((item) => item.value === (projectId || NO_PROJECT));
  const canFile = mode === "existing" ? Boolean(selectedTask) : Boolean(title.trim() && selectedProject);
  const submit = async () => {
    if (!canFile) return;
    const opened = generation.current;
    const done = mode === "existing" && selectedTask
      ? await file({ runId: run.runId, taskId: selectedTask.taskId })
      : await file({
          runId: run.runId,
          newTask: { title, ...(projectId ? { projectId: projectId as Id<"projects"> } : {}) },
        });
    if (done !== undefined && opened === generation.current) {
      onClose();
      onFiled?.();
    }
  };

  return (
    <Dialog
      title="File this run under a task"
      onClose={onClose}
      footer={
        <>
          <button className="btn" type="button" onClick={onClose}>
            Cancel
          </button>
          {/* Pending while the room files it, so a second press can't file it twice. */}
          <Button
            className="btn primary"
            disabled={!canFile}
            onClick={submit}
          >
            File run
          </Button>
        </>
      }
    >
      <p className="run-again-note file-run-note">
        {run.title ?? `${runLabel(run)} run`} with {runLabel(run)}
        {run.machine ? (
          <>
            {" "}
            on <span className="mono machine-name">{run.machine.name}</span>
          </>
        ) : null}
      </p>
      <SegmentedControl
        className="seg surface-seg"
        aria-label="Which task"
        style={{ alignSelf: "flex-start" }}
        value={mode}
        onValueChange={(next) => setMode(next === "new" ? "new" : "existing")}
      >
        <SegmentedControlItem value="existing">
          <span className="surface-label">Existing task</span>
        </SegmentedControlItem>
        <SegmentedControlItem value="new">
          <span className="surface-label">New task</span>
        </SegmentedControlItem>
      </SegmentedControl>
      {mode === "existing" ? (
        <Field className="field">
          <FieldLabel className="label">Task</FieldLabel>
          <Select
            items={taskChoices}
            value={selectedTask?.taskId ?? null}
            onValueChange={(next) => setTaskId(next ? String(next) : "")}
            placeholder={
              tasks === null
                ? "Couldn’t load tasks"
                : tasks === undefined
                  ? "Loading tasks"
                  : taskChoices.length ? "Choose a task" : "No open tasks"
            }
          >
            <SelectTrigger id="file-task" className="select">
              <SelectValue />
            </SelectTrigger>
            <ChoiceList choices={taskChoices} />
          </Select>
        </Field>
      ) : (
        <>
          <Field className="field">
            <FieldLabel className="label">Task title</FieldLabel>
            <Input id="file-title" className="input" value={title} onValueChange={setTitle} />
          </Field>
          <Field className="field">
            <FieldLabel className="label">Project</FieldLabel>
            <Select
              items={projectChoices}
              value={selectedProject?.value ?? null}
              placeholder={projects === undefined ? "Loading projects" : "Choose a project"}
              onValueChange={(next) =>
                setProjectId(next && next !== NO_PROJECT ? String(next) : "")
              }
            >
              <SelectTrigger id="file-project" className="select">
                <SelectValue />
              </SelectTrigger>
              <ChoiceList choices={projectChoices} />
            </Select>
            <FieldDescription className="hint">
              {!selectedProject && projects !== undefined
                ? "That project is no longer available. Choose another project or No project."
                : "You will own the new task."}
            </FieldDescription>
          </Field>
        </>
      )}
    </Dialog>
  );
}
