import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { base } from "../site.config.mjs";
import { editions, guideSource } from "./versions.mjs";

const git = (...args) => execFileSync("git", args, { encoding: "utf8" });
const tags = process.env.STABLE_TAGS ?? git("tag", "--list", "v*");
const versions = editions(tags.split(/\s+/), process.env.STABLE_TAG);
const stage = mkdtempSync(resolve(".versions-"));

function prepare(version) {
  const dir = stage + "/" + version.id;
  mkdirSync(dir);
  for (const name of ["astro.config.mjs", "site.config.mjs", "content.config.mjs", "package.json", "tsconfig.json", "src", "public"]) {
    cpSync(name, dir + "/" + name, { recursive: true, filter: file =>
      !(version.path && ["src/pages", "public/install.sh"].includes(file)) &&
      !(version.id !== "main" && ["src/content/docs", "public/screenshots"].includes(file)) });
  }
  // Only read the release's Markdown and screenshots. Build every edition
  // with the current theme and dependencies, never the tag's build scripts.
  if (version.id !== "main") {
    const tree = "refs/tags/" + version.id + ":docs";
    const files = git("ls-tree", "--full-tree", "-r", "--name-only", tree, "src/content/docs", "public/screenshots");
    for (const file of files.split("\n").filter(Boolean)) {
      if (!/^(src\/content\/docs\/(zh-cn\/)?docs\/[\w-]+\.md|public\/screenshots\/[\w.-]+\.webp)$/.test(file)) {
        throw Error("Unsupported release document or image: " + file);
      }
      mkdirSync(resolve(dir, file, ".."), { recursive: true });
      writeFileSync(dir + "/" + file, execFileSync("git", ["show", tree + "/" + file], { maxBuffer: 16 * 1024 * 1024 }));
    }
  }

  const content = dir + "/src/content/docs/";
  const guides = readdirSync(content + "docs").sort();
  if (!guides.includes("index.md") || guides.join() !== readdirSync(content + "zh-cn/docs").sort().join()) {
    throw Error("Incomplete bilingual docs for " + version.id);
  }
  const anchors = {};
  for (const locale of ["", "zh-cn/"]) {
    for (const file of guides) {
      const target = content + locale + "docs/" + file;
      const source = guideSource(readFileSync(target, "utf8"), version, base + locale);
      writeFileSync(target, source);
      const route = "/" + locale + "docs/" + (file === "index.md" ? "" : file.slice(0, -3) + "/");
      anchors[route] = [...source.matchAll(/\{#([\w-]+)\}/g)].map(match => match[1]);
    }
  }
  return { ...version, anchors };
}

try {
  const manifest = versions.map(prepare);
  const env = { ...process.env, STABLE_TAG: versions[0].id === "main" ? "" : versions[0].id,
    DOCS_MANIFEST: stage + "/versions.json" };
  writeFileSync(env.DOCS_MANIFEST, JSON.stringify(manifest));
  for (const { id, path } of versions) {
    console.log("Building LabDock guides for", id);
    execFileSync(resolve("node_modules/.bin/astro"), ["build"], {
      cwd: stage + "/" + id, env: { ...env, DOCS_PATH: path }, stdio: "inherit",
    });
  }
  const output = stage + "/" + versions[0].id + "/dist";
  for (const { id, path } of versions.slice(1)) {
    mkdirSync(output + "/versions", { recursive: true });
    renameSync(stage + "/" + id + "/dist", output + "/" + path);
  }
  execFileSync(process.execPath, ["scripts/check-output.mjs"], {
    env: { ...env, DOCS_OUTPUT: output }, stdio: "inherit",
  });
  rmSync("dist", { recursive: true, force: true });
  renameSync(output, "dist");
} finally {
  rmSync(stage, { recursive: true, force: true });
}
