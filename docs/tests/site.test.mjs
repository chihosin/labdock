import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { deployment } from "../site.config.mjs";
import { pages } from "../content.config.mjs";
import { frame, stages, stageSeconds, stagePosition, duration, timestamp } from "../src/components/bench/stages.ts";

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
  test(id + " has the same anchors, code samples and link destinations in both languages", () => {
    const structure = text => ({
      anchors: text.match(/\{#[\w-]+\}/g),
      samples: text.match(/^```[\s\S]*?^```/gm),
      links: text.match(/\]\([^)]+\)/g),
    });
    const source = structure(readGuide(id));
    assert.ok(source.anchors?.length);
    assert.deepEqual(structure(readGuide(id, "zh-cn/")), source);
  });
}

test("every demo stage shows a documented command and lands on a stable camera frame", () => {
  assert.equal(new Set(stages.map(s => s.id)).size, stages.length);
  stages.forEach((stage, i) => {
    for (const lang of ["", "zh-cn/"]) {
      const section = readGuide(stage.doc, lang).split("{#" + stage.section + "}")[1]?.split("\n## ")[0];
      assert.ok(section?.includes(stage.command), stage.id + " in " + lang + stage.doc);
    }
    assert.equal(frame(i * stageSeconds).index, i);
    assert.equal(frame(i * stageSeconds).ease, 0);
    assert.equal(frame(stagePosition(i)).index, i);
    assert.equal(frame(stagePosition(i)).ease, 1);
  });
  assert.equal(frame(duration).index, stages.length - 1);
  assert.equal(frame(duration).ease, 0);
});

test("the player shows elapsed time and the full duration", () => {
  assert.equal(timestamp(0), "00:00");
  assert.equal(timestamp(9.99), "00:09");
  assert.equal(timestamp(duration), "00:30");
  assert.equal(timestamp(64), "01:04");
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
