import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { parse } from "parse5";
import { pages } from "../content.config.mjs";
import { base, site } from "../site.config.mjs";
import { stages } from "../src/components/bench/stages.ts";

const origin = site ?? "https://preview.invalid";
const mount = base.slice(0, -1);
const routes = ["/", "/demo/", ...pages.map(([slug]) => slug === "index" ? "/docs/" : "/docs/" + slug + "/")];
const ids = new Map();
const links = [];
for (const name of ["logo.svg", "logo-horizontal.svg", "logo-compact.svg"]) {
  assert.deepEqual(readFileSync("dist/" + name), readFileSync("public/" + name), name);
}

function inspect(node, page) {
  const attr = Object.fromEntries((node.attrs ?? []).map(({name, value}) => [name, value]));
  const { route } = page;
  if (attr.id) ids.get(route).add(attr.id);
  if (node.tagName === "html") assert.equal(attr.lang, page.zh ? "zh-CN" : "en", route);
  if (attr.id === "switch-lang") page.other = attr.href;
  if (attr.rel === "canonical") page.canonical = attr.href;
  if (attr["data-cmd"]) {
    const guide = attr["data-guide"].slice(mount.length).split("#")[0];
    const source = readFileSync("src/content/docs" + guide.slice(0, -1) + ".md", "utf8");
    assert.ok(source.includes(attr["data-cmd"].split(" && ").join("\n")), route + " command differs from " + guide);
  }
  if (attr["aria-controls"] && attr.role === "tab") page.tabs.push(attr["aria-controls"]);
  if (node.tagName === "svg" || node.namespaceURI === "http://www.w3.org/2000/svg") {
    for (const value of Object.values(attr)) {
      for (const [, id] of value.matchAll(/url\(#([^)]+)\)/g)) page.paint.add(id);
    }
  }
  if (attr["data-step"]) {
    page.stages.push(attr["data-step"]);
    // The player resolves these fragments without scrolling the stage out of view.
    if (route.endsWith("/demo/")) ids.get(route).add(attr["data-step"]);
  }
  for (const url of [attr.href, attr.src, attr["data-guide"]]) {
    if (url !== undefined) links.push([route, new URL(url, origin + mount + route)]);
  }
  for (const child of node.content?.childNodes ?? node.childNodes ?? []) inspect(child, page);
}

function inspectPage(route, zh, file, other) {
  const html = readFileSync("dist" + file, "utf8");
  const page = { route, zh, stages: [], tabs: [], paint: new Set() };
  ids.set(route, new Set());
  inspect(parse(html), page);
  for (const id of [...page.tabs, ...page.paint]) assert.ok(ids.get(route).has(id), route + " missing #" + id);
  assert.equal(html.match(/<h1[ >]/g)?.length, 1, route);
  if (route === "/404.html") return;
  assert.ok(!html.includes("starlight-theme-select"), route + " should use the shared light theme");
  assert.equal(page.other, mount + other, "Language switch on " + route);
  if (site) assert.equal(page.canonical, site + mount + route, "Canonical URL on " + route);
  if (zh) assert.ok(html.includes("站内搜索"), route);
  if (!route.includes("/docs/")) assert.deepEqual(page.stages, stages.map(s => s.id), route);
}

for (const route of routes) {
  const chinese = "/zh-cn" + route;
  inspectPage(route, false, route + "index.html", chinese);
  inspectPage(chinese, true, chinese + "index.html", route);
}
inspectPage("/404.html", false, "/404.html");

for (const file of readdirSync("dist/_astro").filter(name => name.endsWith(".css"))) {
  const css = readFileSync("dist/_astro/" + file, "utf8");
  for (const [,url] of css.matchAll(/url\(["']?([^"')]+)["']?\)/g)) {
    if (!url.startsWith("#")) links.push([file, new URL(url, origin + base + "_astro/" + file)]);
  }
}

for (const [from, { origin: host, pathname, hash }] of links) {
  if (host !== origin) continue;
  assert.ok(pathname.startsWith(base), from + " escapes " + base + " via " + pathname);
  const target = decodeURIComponent(pathname.slice(mount.length));
  if (target.endsWith("/")) {
    assert.ok(ids.has(target), from + " links to missing " + target);
    if (hash) assert.ok(ids.get(target).has(decodeURIComponent(hash.slice(1))), from + " links to missing " + target + hash);
  } else {
    assert.ok(statSync("dist" + target).isFile(), from + " has missing asset " + target);
  }
}

if (site) {
  const sitemap = readFileSync("dist/sitemap-0.xml", "utf8");
  const found = [...sitemap.matchAll(/<loc>([^<]+)<\/loc>/g)].map(m => m[1]);
  const expected = [...ids.keys()].filter(route => route !== "/404.html").map(route => site + mount + route);
  assert.deepEqual(found.sort(), expected.sort(), "Published page list");
}
const { languages } = JSON.parse(readFileSync("dist/pagefind/pagefind-entry.json", "utf8"));
for (const code of ["en", "zh-cn"]) assert.equal(languages[code].page_count, pages.length, code);
console.log("Verified %d pages at %s, %d references and both search indexes.", ids.size, base, links.length);
