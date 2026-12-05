import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { generateWhsecSecret, signStandardWebhook } from "../src/mcpWebhookReceiver.ts";
import { runWebhookReceiverCli } from "../src/webhookReceiverCli.ts";
import { tempDir } from "./support.ts";

function makeSignedPost(
  secret: string,
  bodyObj: Record<string, unknown>,
  opts: { id?: string; subscriptionId?: string } = {},
) {
  const raw = JSON.stringify(bodyObj);
  const id = opts.id ?? `msg_${Math.random().toString(36).slice(2, 10)}`;
  const ts = Math.floor(Date.now() / 1000);
  const sig = signStandardWebhook(secret, id, ts, raw);
  return {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "webhook-id": id,
      "webhook-timestamp": String(ts),
      "webhook-signature": sig,
      ...(opts.subscriptionId ? { "x-mcp-subscription-id": opts.subscriptionId } : {}),
    },
    body: raw,
  };
}

describe("uplink webhook-receiver CLI", () => {
  test("rejects invalid arguments, conflicting secret sources, and colliding well-known path", async () => {
    const ac = new AbortController();
    const base = { signal: ac.signal, stdout: () => {}, stderr: () => {} };

    await expect(runWebhookReceiverCli({ ...base, port: 70_000 })).rejects.toThrow(/--port/);
    await expect(runWebhookReceiverCli({ ...base, maxEvents: 0 })).rejects.toThrow(/--max-events/);
    await expect(runWebhookReceiverCli({ ...base, secret: "bad_secret" })).rejects.toThrow(/whsec_/);
    await expect(
      runWebhookReceiverCli({ ...base, secret: generateWhsecSecret(), secretFile: "/tmp/x" }),
    ).rejects.toThrow(/not both/);
    await expect(
      runWebhookReceiverCli({
        ...base,
        secret: generateWhsecSecret(),
        wellKnown: true,
        path: "/.well-known/mcp-webhook-receiver.json",
      }),
    ).rejects.toThrow(/--well-known/);
  });

  test("auto-generates secret, serves well-known discovery, echoes verification, handles gap/terminated/event, and exits cleanly after --max-events", async () => {
    const ac = new AbortController();
    const lines: string[] = [];
    let readyInfo!: { url: string; path: string; port: number; wellKnownUrl?: string; generatedSecret?: string };

    const runPromise = runWebhookReceiverCli({
      wellKnown: true,
      maxEvents: 1,
      json: true,
      signal: ac.signal,
      stdout: (t) => lines.push(t),
      stderr: () => {},
      onReady: (info) => {
        readyInfo = info;
      },
    });

    while (!readyInfo) await new Promise((r) => setTimeout(r, 10));
    expect(readyInfo.generatedSecret?.startsWith("whsec_")).toBe(true);
    expect(readyInfo.wellKnownUrl).toBeDefined();

    // 1. Well-known endpoint lists the hook path
    const wk = await fetch(readyInfo.wellKnownUrl!);
    expect(wk.status).toBe(200);
    expect(await wk.json()).toEqual({ receivers: [readyInfo.path] });

    const secret = readyInfo.generatedSecret!;

    // 2. Signed verification challenge -> 200 { challenge }
    const vRes = await fetch(
      readyInfo.url,
      makeSignedPost(secret, { type: "verification", challenge: "chal_xyz" }, { id: "msg_verify" }),
    );
    expect(vRes.status).toBe(200);
    expect(await vRes.json()).toEqual({ challenge: "chal_xyz" });

    // 3. Signed gap and terminated envelopes do not consume the --max-events budget
    const gRes = await fetch(
      readyInfo.url,
      makeSignedPost(secret, { type: "gap", cursor: "ev1:7" }, { id: "msg_gap", subscriptionId: "sub_1" }),
    );
    expect(gRes.status).toBe(200);
    const tRes = await fetch(
      readyInfo.url,
      makeSignedPost(
        secret,
        { type: "terminated", error: { code: -32024, message: "Revoked" } },
        { id: "msg_term", subscriptionId: "sub_1" },
      ),
    );
    expect(tRes.status).toBe(200);

    // 4. First real event reaches maxEvents: 1 and shuts receiver down cleanly
    const evRes = await fetch(
      readyInfo.url,
      makeSignedPost(
        secret,
        {
          eventId: "evt_one",
          name: "room.message.addressed",
          timestamp: new Date().toISOString(),
          cursor: "ev1:8",
          data: { messageId: "m1" },
        },
        { id: "msg_ev1", subscriptionId: "sub_1" },
      ),
    );
    expect(evRes.status).toBe(200);

    const summary = await runPromise;
    expect(summary.handledEvents).toBe(1);

    const parsed = lines.map((l) => JSON.parse(l.trim()) as Record<string, unknown>);
    expect(parsed.map((p) => p.type)).toEqual(["ready", "gap", "terminated", "event"]);
    expect(parsed[1]).toMatchObject({ type: "gap", cursor: "ev1:7", subscriptionId: "sub_1" });
    expect(parsed[3]).toMatchObject({
      type: "event",
      subscriptionId: "sub_1",
      event: { eventId: "evt_one", name: "room.message.addressed" },
    });
  });

  test("supports --secret-file, --old-secret rotation, and --state-file replay deduplication across restarts without leaking secrets to stdout", async () => {
    const dir = await tempDir("webhook-cli-state-");
    const secretFile = join(dir, "secret.txt");
    const stateFile = join(dir, "replay.json");
    const secretNew = generateWhsecSecret();
    const secretOld = generateWhsecSecret();
    await writeFile(secretFile, `${secretNew}\n`, "utf8");

    // Session 1: accepts a delivery signed with secretOld and saves replay state atomically
    const out1: string[] = [];
    let ready1!: { url: string };
    const ac1 = new AbortController();
    const p1 = runWebhookReceiverCli({
      path: "/hooks/rot",
      secretFile,
      oldSecrets: [secretOld],
      stateFile,
      maxEvents: 1,
      json: true,
      signal: ac1.signal,
      stdout: (t) => out1.push(t),
      stderr: () => {},
      onReady: (info) => {
        ready1 = info;
      },
    });
    while (!ready1) await new Promise((r) => setTimeout(r, 10));

    // Supplied secret MUST NOT be printed in stdout!
    expect(out1.join("")).not.toContain(secretNew);
    expect(out1.join("")).not.toContain(secretOld);

    const delivery = makeSignedPost(
      secretOld,
      {
        eventId: "evt_rot_1",
        name: "room.task.changed",
        timestamp: new Date().toISOString(),
        data: { taskId: "task_1", change: "ready" },
      },
      { id: "msg_dedup_across_restart", subscriptionId: "sub_rot" },
    );
    expect((await fetch(ready1.url, delivery)).status).toBe(200);
    expect((await p1).handledEvents).toBe(1);

    // Session 2: restarts with same --state-file -> replaying msg_dedup_across_restart returns 200 duplicate without re-emitting!
    const out2: string[] = [];
    let ready2!: { url: string };
    const ac2 = new AbortController();
    const p2 = runWebhookReceiverCli({
      path: "/hooks/rot",
      secretFile,
      oldSecrets: [secretOld],
      stateFile,
      json: true,
      signal: ac2.signal,
      stdout: (t) => out2.push(t),
      stderr: () => {},
      onReady: (info) => {
        ready2 = info;
      },
    });
    while (!ready2) await new Promise((r) => setTimeout(r, 10));

    const dupRes = await fetch(ready2.url, delivery);
    expect(dupRes.status).toBe(200);
    ac2.abort();
    const summary2 = await p2;
    expect(summary2.handledEvents).toBe(0);
    const parsed2 = out2.map((l) => JSON.parse(l.trim()) as Record<string, unknown>);
    expect(parsed2.filter((p) => p.type === "event")).toEqual([]);
  });

  test("executes --exec with event env vars, returns 503 on non-zero exit so retry succeeds, and wires through main()", async () => {
    const dir = await tempDir("webhook-cli-exec-");
    const markerFile = join(dir, "woke.json");
    const failOnceFile = join(dir, "fail-once");
    await writeFile(failOnceFile, "1", "utf8");

    // Cross-platform Node one-liner: fails first time (removing failOnceFile), succeeds second time writing env vars.
    const scriptPath = join(dir, "wake.mjs");
    await writeFile(
      scriptPath,
      `import { existsSync, unlinkSync, writeFileSync } from "node:fs";
if (existsSync(${JSON.stringify(failOnceFile)})) {
  unlinkSync(${JSON.stringify(failOnceFile)});
  process.stderr.write("transient wake error\\n");
  process.exit(1);
}
writeFileSync(${JSON.stringify(markerFile)}, JSON.stringify({
  name: process.env.UPLINK_EVENT_NAME,
  id: process.env.UPLINK_EVENT_ID,
  sub: process.env.UPLINK_SUBSCRIPTION_ID,
  taskId: process.env.UPLINK_TASK_ID,
}));
`,
      "utf8",
    );

    const secret = generateWhsecSecret();
    const out: string[] = [];
    const ac = new AbortController();
    let url = "";

    let cliDone = false;
    let errText = "";
    const cliPromise = main(
      [
        "--json",
        "webhook-receiver",
        "--path",
        "/hooks/exec",
        "--secret",
        secret,
        "--exec",
        `"${process.execPath}" "${scriptPath}"`,
        "--once",
      ],
      {
        signal: ac.signal,
        stdout: (t) => {
          out.push(t);
          const trimmed = t.trim();
          if (trimmed.startsWith("{")) {
            const obj = JSON.parse(trimmed) as { type?: string; url?: string };
            if (obj.type === "ready" && obj.url) url = obj.url;
          }
        },
        stderr: (t) => {
          errText += t;
        },
        env: { ...process.env, UPLINK_HOME: dir },
      },
    ).finally(() => {
      cliDone = true;
    });

    while (!url && !cliDone) await new Promise((r) => setTimeout(r, 10));
    expect(errText).toBe("");
    expect(url).toMatch(/^http:\/\/127\.0\.0\.1:\d+\/hooks\/exec$/);

    const postInit = makeSignedPost(
      secret,
      {
        eventId: "evt_exec_1",
        name: "room.task.changed",
        timestamp: new Date().toISOString(),
        data: { taskId: "tsk_42", change: "ready" },
      },
      { id: "msg_exec_1", subscriptionId: "sub_exec" },
    );

    // First attempt: --exec exits 1 -> receiver returns HTTP 503 (does NOT commit replay or exit!)
    expect((await fetch(url, postInit)).status).toBe(503);

    // Retry with same webhook-id: --exec exits 0 -> receiver returns HTTP 200 and exits cleanly (--once)!
    expect((await fetch(url, postInit)).status).toBe(200);
    await cliPromise;

    const woke = JSON.parse(await readFile(markerFile, "utf8")) as Record<string, string>;
    expect(woke).toEqual({
      name: "room.task.changed",
      id: "evt_exec_1",
      sub: "sub_exec",
      taskId: "tsk_42",
    });
  });

  test("cancels a hanging --exec subprocess promptly when the stop signal aborts", async () => {
    const dir = await tempDir("webhook-cli-cancel-");
    const startedFile = join(dir, "started.txt");
    const grandchildPidFile = join(dir, "grandchild.txt");
    const stateFile = join(dir, "replay.json");
    const grandchildScript = join(dir, "grandchild.mjs");
    const hangScript = join(dir, "hang.mjs");
    // Spawn a redirected-stdio descendant that ignores SIGTERM while the parent exits promptly on
    // SIGTERM — verifies process-group SIGKILL escalation still terminates surviving descendants!
    await writeFile(
      grandchildScript,
      `import { writeFileSync } from "node:fs";
process.on("SIGTERM", () => {});
writeFileSync(${JSON.stringify(grandchildPidFile)}, String(process.pid), "utf8");
setInterval(() => {}, 1000);
`,
      "utf8",
    );
    await writeFile(
      hangScript,
      `import { spawn } from "node:child_process";
import { writeFileSync } from "node:fs";
spawn(process.execPath, [${JSON.stringify(grandchildScript)}], { stdio: "ignore" });
writeFileSync(${JSON.stringify(startedFile)}, String(process.pid), "utf8");
setInterval(() => {}, 1000);
`,
      "utf8",
    );

    const secret = generateWhsecSecret();
    const ac = new AbortController();
    let readyInfo!: { url: string };
    const runPromise = runWebhookReceiverCli({
      path: "/hooks/hang",
      secret,
      stateFile,
      exec: `"${process.execPath}" "${hangScript}"`,
      json: true,
      signal: ac.signal,
      stdout: () => {},
      stderr: () => {},
      onReady: (info) => {
        readyInfo = info;
      },
    });

    while (!readyInfo) await new Promise((r) => setTimeout(r, 10));

    const deliveryPromise = fetch(
      readyInfo.url,
      makeSignedPost(
        secret,
        {
          eventId: "evt_hang_1",
          name: "room.message.addressed",
          timestamp: new Date().toISOString(),
          data: { messageId: "m_hang" },
        },
        { id: "msg_hang_1", subscriptionId: "sub_hang" },
      ),
    );

    // Wait until BOTH the launcher and its redirected-stdio SIGTERM-ignoring grandchild have started.
    let childPid = 0;
    let grandchildPid = 0;
    const startDeadline = Date.now() + 3000;
    while ((!childPid || !grandchildPid) && Date.now() < startDeadline) {
      try {
        if (!childPid) {
          const text = await readFile(startedFile, "utf8");
          if (text.trim()) childPid = Number(text.trim());
        }
      } catch {
        // Not written yet.
      }
      try {
        if (!grandchildPid) {
          const text = await readFile(grandchildPidFile, "utf8");
          if (text.trim()) grandchildPid = Number(text.trim());
        }
      } catch {
        // Not written yet.
      }
      if (!childPid || !grandchildPid) await new Promise((r) => setTimeout(r, 15));
    }
    expect(childPid).toBeGreaterThan(0);
    expect(grandchildPid).toBeGreaterThan(0);

    // Trigger stop signal (as SIGINT/SIGTERM does) and assert prompt teardown + HTTP 503!
    const stopStarted = Date.now();
    ac.abort();
    const [res, summary] = await Promise.all([deliveryPromise, runPromise]);
    const stopElapsedMs = Date.now() - stopStarted;

    expect(res.status).toBe(503);
    expect(summary.handledEvents).toBe(0);
    expect(stopElapsedMs).toBeLessThan(3000);

    // Confirm BOTH the launcher and its redirected-stdio grandchild are terminated!
    for (const pid of [childPid, grandchildPid]) {
      let alive = true;
      const deadDeadline = Date.now() + 1000;
      while (alive && Date.now() < deadDeadline) {
        try {
          process.kill(pid, 0);
          await new Promise((r) => setTimeout(r, 20));
        } catch {
          alive = false;
        }
      }
      expect(alive).toBe(false);
    }
    await expect(readFile(stateFile, "utf8")).rejects.toThrow(/ENOENT/);
  });
});
