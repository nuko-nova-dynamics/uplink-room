import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";
import {
  CONNECTOR_INSTRUCTIONS,
  INSTRUCTIONS,
  PERSON_INSTRUCTIONS,
  RUN_TOOL,
  RUNS_WAIT_TOOL,
  UPLOAD_TOOL,
  WAIT_TOOL,
} from "../../packages/protocol/src/mcp.ts";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

/** Every Room API function defined via room/account/pair/runQuery|Mutation in packages/backend/convex. */
function roomApiFunctions() {
  const dir = resolve(root, "packages/backend/convex");
  const fns = new Set();
  for (const name of readdirSync(dir)) {
    if (!name.endsWith(".ts") || name.endsWith(".test.ts")) continue;
    const src = readFileSync(resolve(dir, name), "utf8");
    for (const m of src.matchAll(/(?:room|account|pair|run)(?:Query|Mutation)\(\{\s*name:\s*"([a-zA-Z]+\.[a-zA-Z]+)"/g)) {
      fns.add(m[1]);
    }
  }
  return fns;
}

/**
 * The commands the Rust `uplink` defines (crates/uplink/src/cli): its BUILTINS list, plus every
 * name given to a command with a description. Subcommand names count too.
 */
function cliCommands() {
  const dir = resolve(root, "crates/uplink/src/cli");
  const cmds = new Set();
  const main = readFileSync(resolve(dir, "mod.rs"), "utf8");
  const builtins = /const BUILTINS: &\[&str\] = &\[([^\]]*)\]/.exec(main);
  for (const m of builtins[1].matchAll(/"([a-z][a-z0-9-]*)"/g)) cmds.add(m[1]);
  // A word that is a command alone and a Room API module with a function after it (`uplink inbox`).
  for (const m of main.matchAll(/first == Some\("([a-z][a-z0-9-]*)"\) && words == 1/g)) cmds.add(m[1]);
  for (const entry of readdirSync(dir, { recursive: true })) {
    const rel = String(entry).replaceAll("\\", "/");
    // command.rs holds the parser and its tests' own command trees.
    if (!rel.endsWith(".rs") || rel === "command.rs") continue;
    const src = readFileSync(resolve(dir, rel), "utf8");
    for (const m of src.matchAll(/Command::new\(\s*"([a-z][a-z0-9-]*)",/g)) cmds.add(m[1]);
  }
  return cmds;
}

const LOCAL_MCP_TOOLS = new Set([UPLOAD_TOOL, RUN_TOOL, WAIT_TOOL, RUNS_WAIT_TOOL, "wait_for_named_runs"]);

function mcpToolTokens(text, modules) {
  const found = new Set();
  for (const m of text.matchAll(/\b([a-z][a-zA-Z0-9]*_[a-zA-Z0-9_]+)\b/g)) {
    const token = m[1];
    const prefix = token.slice(0, token.indexOf("_"));
    if (modules.has(prefix) || LOCAL_MCP_TOOLS.has(token)) found.add(token);
  }
  return [...found].sort();
}

test("every Room API tool name in MCP instructions exists in the backend catalog or local MCP tool set", () => {
  const fns = roomApiFunctions();
  const modules = new Set([...fns].map((fn) => fn.split(".")[0]));
  const validTools = new Set([...fns].map((fn) => fn.replaceAll(".", "_")));
  const validLocal = new Set([...validTools, ...LOCAL_MCP_TOOLS]);

  for (const [label, text] of [
    ["INSTRUCTIONS", INSTRUCTIONS],
    ["PERSON_INSTRUCTIONS", PERSON_INSTRUCTIONS],
  ]) {
    const mentioned = mcpToolTokens(text, modules);
    expect(mentioned.length, `${label} should mention Room API tools`).toBeGreaterThan(5);
    expect(mentioned.filter((t) => !validLocal.has(t)), `${label} has unknown tool names`).toEqual([]);
  }

  const connectorTools = mcpToolTokens(CONNECTOR_INSTRUCTIONS, modules);
  expect(connectorTools.filter((t) => !validTools.has(t)), "CONNECTOR_INSTRUCTIONS must only mention Room API tools").toEqual([]);
  expect(connectorTools.filter((t) => LOCAL_MCP_TOOLS.has(t))).toEqual([]);
});

test("every uplink command in the CLI guide and the shipped uplink SKILL.md matches a real CLI command or Room API function", () => {
  const fns = roomApiFunctions();
  const modules = new Set([...fns].map((fn) => fn.split(".")[0]));
  const topCmds = cliCommands();

  const checkDoc = (label, text) => {
    const unknown = [];
    for (const m of text.matchAll(/\buplink[ \t]+([a-z][a-zA-Z0-9-]*)(?:[ \t]+([a-z][a-zA-Z0-9]*))?/g)) {
      const [, first, second] = m;
      if (topCmds.has(first)) continue;
      if (modules.has(first)) {
        if (second && !fns.has(`${first}.${second}`)) unknown.push(`uplink ${first} ${second}`);
        continue;
      }
      unknown.push(`uplink ${first}`);
    }
    expect(unknown, `${label} references unknown uplink commands`).toEqual([]);
  };

  checkDoc("guide.txt", readFileSync(resolve(root, "crates/uplink/src/cli/guide.txt"), "utf8"));
  const skill = readFileSync(resolve(root, "crates/uplink/skills/uplink/SKILL.md"), "utf8");
  checkDoc("SKILL.md", skill);
});

test("every repo-relative file path cited in AGENTS.md exists on disk", () => {
  const agents = readFileSync(resolve(root, "AGENTS.md"), "utf8");
  const repoRoots = /^(?:apps|packages|scripts|docs|specs|patches|research)\//;
  const topFiles = /^(?:README|GLOSSARY|DESIGN|CONTRIBUTING|SECURITY|AGENTS|NEON-LOOP)\.md$/;
  const missing = [];
  for (const m of agents.matchAll(/`([A-Za-z0-9_.-]+(?:\/[A-Za-z0-9_.-]+)*\/?)`/g)) {
    const token = m[1];
    if (!repoRoots.test(token) && !topFiles.test(token)) continue;
    if (token.includes("node_modules/")) continue;
    if (!existsSync(resolve(root, token))) missing.push(token);
  }
  expect(missing, "AGENTS.md cites missing repo paths").toEqual([]);
});
