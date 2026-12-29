import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { deployment } from "../site.config.mjs";
import { pages } from "../content.config.mjs";
import { initial, transition, requestMs, boardStatus } from "../src/components/bench/sharing.ts";

test("root and GitHub project path use the same public origin", () => {
  assert.deepEqual(deployment(), { site: undefined, base: "/" });
  const site = "https://chihosin.github.io";
  assert.deepEqual(deployment(site), { site, base: "/" });
  assert.deepEqual(deployment(site + "/labdock"), { site, base: "/labdock/" });
  for (const tail of ["?x", "#host"]) assert.throws(() => deployment(site + tail));
});

const readGuide = (id, lang = "") =>
  readFileSync("src/content/docs/" + lang + "docs/" + id + ".md", "utf8");

test("both guide collections match the sidebar", () => {
  const files = pages.map(([slug]) => slug + ".md").sort();
  for (const lang of ["", "zh-cn/"]) {
    assert.deepEqual(readdirSync("src/content/docs/" + lang + "docs").sort(), files);
  }
});

for (const [id] of pages) {
  test(id + " has the same anchors, code samples, links and screenshots in both languages", () => {
    const structure = text => ({
      anchors: text.match(/\{#[\w-]+\}/g),
      samples: text.match(/^```[\s\S]*?^```/gm),
      links: text.match(/\]\([^)]+\)/g),
      screenshots: text.match(/screenshots\/[\w-]+\.webp/g),
    });
    const source = structure(readGuide(id));
    assert.ok(source.anchors?.length);
    assert.deepEqual(structure(readGuide(id, "zh-cn/")), source);
  });
}

test("only the writer can send or approve a request from the other terminal", () => {
  assert.equal(transition(initial, "B", "send"), undefined);
  assert.equal(transition(initial, "A", "accept"), undefined);
  assert.equal(transition(initial, "A", "request"), undefined);
  const pending = transition(initial, "B", "request");
  assert.deepEqual(pending, { writer: "A", requester: "B" });
  for (const action of ["request", "accept", "deny", "release", "send"]) {
    assert.equal(transition(pending, "B", action), undefined);
  }
  const transferred = transition(pending, "A", "accept");
  assert.deepEqual(transferred, { writer: "B", requester: null });
  assert.equal(transition(transferred, "B", "send"), transferred);
  assert.equal(transition(transferred, "A", "send"), undefined);
  assert.deepEqual(transition(transition(transferred, "A", "request"), "B", "accept"), initial);
});

test("expiry, cancellation and refusal leave the writer in control", () => {
  assert.equal(requestMs, 30_000);
  const pending = transition(initial, "B", "request");
  assert.equal(transition(pending, "A", "cancel"), undefined);
  assert.deepEqual(transition(pending, "B", "cancel"), initial);
  assert.deepEqual(transition(pending, "B", "expire"), initial);
  assert.deepEqual(transition(pending, "A", "deny"), initial);
});

test("release clears pending input without promoting the other terminal", () => {
  const free = transition(transition(initial, "B", "request"), "A", "release");
  assert.deepEqual(free, { writer: null, requester: null });
  assert.equal(transition(free, "B", "send"), undefined);
  assert.deepEqual(transition(free, "B", "request"), { writer: "B", requester: null });
  assert.deepEqual(transition(free, "A", "request"), initial);
});

test("the example prompt and status match the ESP32-S3 shell", () => {
  const firmware = readFileSync("../tools/lab/s3-shell/main.c", "utf8");
  const config = readFileSync("../tools/lab/s3-shell/prj.conf", "utf8");
  const example = readFileSync("src/components/bench/SharedConsole.astro", "utf8");
  assert.ok(firmware.includes(boardStatus(1234).replace("1234", "%u")));
  assert.ok(example.includes(config.match(/CONFIG_SHELL_PROMPT_UART="(.+)"/)[1].trim()));
  for (const cmd of ["echo", "status"]) {
    assert.ok(firmware.includes("SHELL_CMD_ARG(" + cmd + ","));
    assert.ok(example.includes("lab " + cmd));
  }
});

test("all three self-contained marks share the same LabDock icon and letter outlines", () => {
  const [icon, horizontal, compact] = ["logo", "logo-horizontal", "logo-compact"].map(name => {
    const svg = readFileSync("public/" + name + ".svg", "utf8");
    assert.match(svg, /<title>LabDock<\/title>/);
    assert.doesNotMatch(svg, /<(text|image|script|foreignObject)\b|\bhref=|url\(/i);
    return Array.from(svg.matchAll(/<path [^>]*?\bd="([^"]+)"/g), match => match[1]);
  });
  assert.ok(icon.length);
  for (const lockup of [horizontal, compact]) assert.deepEqual(lockup.slice(0, icon.length), icon);
  const letters = paths => paths.slice(icon.length + 1, icon.length + 8);
  assert.equal(letters(horizontal).length, 7);
  assert.deepEqual(letters(compact), letters(horizontal));
});

test("standalone SVG fills match the site palette", () => {
  const css = readFileSync("src/styles/palette.css", "utf8");
  const colors = Object.fromEntries(css.matchAll(/--([\w-]+):\s*(#[\da-f]{6})/gi).map(([, key, value]) => [key, value]));
  for (const name of ["logo", "logo-horizontal", "logo-compact"]) {
    const svg = readFileSync("public/" + name + ".svg", "utf8").toLowerCase();
    const fills = new Set(svg.matchAll(/fill="(#[\da-f]{6})"/g).map(([, fill]) => fill));
    const expected = new Set([colors.ink, colors.accent, colors.signal]);
    if (name !== "logo") expected.add(colors.paper);
    assert.deepEqual(fills, expected, name);
  }
});
