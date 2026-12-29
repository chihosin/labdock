import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { createInterface } from "node:readline";
import { pages } from "../content.config.mjs";

const binary = resolve(process.argv[2] ?? "../target/debug/labdock");
const guide = id => readFileSync("src/content/docs/docs/" + id + ".md", "utf8");
const workspace = mkdtempSync(resolve(tmpdir(), "labdock-docs-"));
const options = { cwd: workspace, env: { HOME: workspace, XDG_STATE_HOME: workspace } };
const run = (...args) => execFileSync(binary, args, { ...options, encoding: "utf8", timeout: 10000 }).trim();

// Inspect help only. Never execute commands extracted from Markdown.
function checkExamples() {
  const top = run("--help");
  const verbs = new Set([...top.matchAll(/^  ([a-z]+) +/gm)].map(m => m[1]));
  const takesValue = new Set([...top.matchAll(/^ +(--[\w-]+) </gm)].map(m => m[1]));
  const help = new Map();
  const capabilities = JSON.parse(run("capabilities"));
  let count = 0;
  for (const [id] of pages) {
    for (const [, block] of guide(id).matchAll(/^```sh\n([\s\S]*?)^```/gm)) {
      for (const line of block.replaceAll("\\\n", " ").split("\n")) {
        if (!line.startsWith("labdock ")) continue;
        const words = line.split(/\s+/).slice(1);
        const cmd = words.findIndex((word, i) => verbs.has(word) && !takesValue.has(words[i - 1]));
        const verb = words[cmd];
        if (cmd < 0) assert.ok(["labdock --help", "labdock --version"].includes(line), line);
        else if (!help.has(verb)) help.set(verb, run("help", verb));
        if (words.includes("--summary")) assert.ok(capabilities.summary.includes(verb), line);
        for (const [i, word] of words.entries()) {
          if (!word.startsWith("--")) continue;
          const usage = cmd < 0 || i < cmd ? top : help.get(verb);
          assert.ok(usage.match(/--[\w-]+/g).includes(word), id + " " + word + " in " + line);
        }
        count++;
      }
    }
  }
  console.log("Checked commands and flag names in %d examples against %s.", count, run("--version"));
}

async function checkLoopback() {
  const start = guide("start");
  const serve = ["serve", "--fixture-only", "--bind", "127.0.0.1:0", "--no-tui"];
  const ping = ["serial", "serial-00", "--command", "ping", "--duration", "1"];
  assert.ok(start.includes("labdock " + serve.join(" ")));
  const client = 'labdock --endpoint "$ADDR" --json ';
  for (const command of ["list", ping.join(" ")]) assert.ok(start.includes(client + command));
  const expected = start.match(/```jsonl\n([\s\S]*?)\n```/)[1].split("\n").map(JSON.parse);
  const host = spawn(binary, serve, { ...options, stdio: ["ignore", "pipe", "inherit"] });
  const lines = createInterface({ input: host.stdout });
  const exit = once(host, "exit");
  try {
    const [line] = await once(lines, "line", { signal: AbortSignal.timeout(10000) });
    const ready = JSON.parse(line);
    assert.equal(ready.event, "ready");
    assert.equal(ready.fixture_only, true);
    assert.match(ready.endpoint, /^127\.0\.0\.1:\d+$/);
    const invoke = (...args) => run("--endpoint", ready.endpoint, "--json", ...args);
    const inventory = JSON.parse(invoke("list"));
    assert.equal(inventory.fixture_only, true);
    assert.ok(inventory.interfaces.some(row => row.id === "serial-00"));
    assert.deepEqual(invoke(...ping).split("\n").map(JSON.parse), expected);
    const result = JSON.parse(invoke("--summary", "list", "serial-00"));
    assert.equal(result.status, "succeeded");
    assert.deepEqual(JSON.parse(run("run", result.run)), result);
    console.log("Verified the loopback inventory, ping transcript and saved summary.");
  } finally {
    lines.close();
    host.kill("SIGINT");
    await exit;
  }
}

try {
  checkExamples();
  await checkLoopback();
} finally {
  rmSync(workspace, { recursive: true, force: true });
}
