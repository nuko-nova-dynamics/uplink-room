import { useState } from "react";
import { MAX_MESSAGE_FILES } from "@uplink-room/protocol";
import { Field, FieldLabel } from "@ui-sdk/react/field";
import { Input } from "@ui-sdk/react/input";
import { api, type Id } from "../lib/api";
import { NO_CAPTURE } from "../lib/analytics";
import { fileSize } from "../lib/chat";
import { useRoomQuery } from "../lib/session";

export type TaskFileChoice = { fileId: Id<"files">; name: string; size: number };

/** Link by ID, never upload private task material into the team's shared project. */
export function TaskFilePicker({
  projectId,
  files,
  onChange,
}: {
  projectId: Id<"projects">;
  files: TaskFileChoice[];
  onChange: (files: TaskFileChoice[]) => void;
}) {
  const [open, setOpen] = useState(false);
  const [prefix, setPrefix] = useState("");
  const choices = useRoomQuery(api.tasks.projectFileChoices, open ? { projectId, prefix } : "skip");
  return (
    <section className={`field ${NO_CAPTURE}`} aria-label="Linked project files">
      <span className="label">Linked project files</span>
      {files.map((file) => (
        <div className="row-flex" key={file.fileId}>
          <span>
            {file.name} ({fileSize(file.size)})
          </span>
          <button
            type="button"
            className="btn"
            aria-label={`Unlink ${file.name}`}
            onClick={() => onChange(files.filter((f) => f.fileId !== file.fileId))}
          >
            Unlink
          </button>
        </div>
      ))}
      <button type="button" className="btn" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? "Hide project files" : "Link a project file"}
      </button>
      {open ? (
        <>
          <p className="hint">
            Choose an existing project file. Linking it does not change who can open it.
          </p>
          <Field className="field">
            <FieldLabel className="label">File name starts with</FieldLabel>
            <Input className="input" value={prefix} onValueChange={setPrefix} />
          </Field>
          {(choices?.files ?? []).map((file) => {
            const linked = files.some((f) => f.fileId === file.fileId);
            return (
              <button
                key={file.fileId}
                type="button"
                className="btn"
                disabled={linked || files.length >= MAX_MESSAGE_FILES}
                onClick={() => onChange([...files, file])}
              >
                {linked ? "Linked:" : "Link:"} {file.name} ({fileSize(file.size)})
              </button>
            );
          })}
          <span className="hint" role="status">
            {files.length >= MAX_MESSAGE_FILES
              ? `At most ${MAX_MESSAGE_FILES} files per task.`
              : !choices
                ? "Loading project files…"
                : !choices.files.length
                  ? "No matching project files."
                  : choices.more
                    ? "Showing the first 10 matches. Type more of the file name to narrow the list."
                    : ""}
          </span>
        </>
      ) : null}
    </section>
  );
}
