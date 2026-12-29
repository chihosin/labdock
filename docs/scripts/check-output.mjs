import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { parse } from "parse5";
import { pages, repository } from "../content.config.mjs";
import { base, site } from "../site.config.mjs";

const origin = site ?? "https://preview.invalid";
const stable = process.env.STABLE_TAG;
const mount = base.slice(0, -1);
const routes = ["/", "/demo/", ...pages.map(([slug]) => slug === "index" ? "/docs/" : "/docs/" + slug + "/")];
const ids = new Map();
const links = [];
for (const name of ["logo.svg", "logo-horizontal.svg", "logo-compact.svg", "install.sh"]) {
  assert.deepEqual(readFileSync("dist/" + name), readFileSync("public/" + name), name);
}
const notices = readFileSync("dist/notices.txt", "utf8");
for (const file of ["NOTICE.txt", "../LICENSE"]) {
  assert.ok(notices.includes(readFileSync(file, "utf8")), "Missing website notice " + file);
}

function textContent(node) {
  return node.value ?? node.childNodes.map(textContent).join("");
}

function inspect(node, page) {
  const attr = Object.fromEntries((node.attrs ?? []).map(({name, value}) => [name, value]));
  const { route } = page;
  if (attr.id) ids.get(route).add(attr.id);
  if (node.tagName === "html") assert.equal(attr.lang, page.zh ? "zh-CN" : "en", route);
  if (attr.id === "switch-lang") page.other = attr.href;
  if (attr.rel === "canonical") page.canonical = attr.href;
  if ("data-install" in attr) page.install = textContent(node);
  if (attr.class === "version") page.release = attr.href;
  if (attr["data-guide"]) {
    page.installers.push([attr["aria-label"], attr["data-args"], attr["data-guide"], attr["aria-pressed"]]);
  }
  if (attr["aria-controls"] && attr.role === "tab") page.tabs.push(attr["aria-controls"]);
  if (node.tagName === "svg" || node.namespaceURI === "http://www.w3.org/2000/svg") {
    for (const value of Object.values(attr)) {
      for (const [, id] of value.matchAll(/url\(#([^)]+)\)/g)) page.paint.add(id);
    }
  }
  if ("data-console" in attr) page.consoles++;
  if (attr["data-peer"]) page.peers.push([attr["data-peer"], attr["data-role"]]);
  if (node.tagName === "source" && attr.srcset) {
    for (const candidate of attr.srcset.split(",")) {
      links.push([route, new URL(candidate.trim().split(/\s+/)[0], origin + mount + route)]);
    }
  }
  for (const url of [attr.href, attr.src, attr["data-guide"]]) {
    if (url !== undefined) links.push([route, new URL(url, origin + mount + route)]);
  }
  for (const child of node.content?.childNodes ?? node.childNodes ?? []) inspect(child, page);
}

function inspectPage(route, zh, file, other) {
  const html = readFileSync("dist" + file, "utf8");
  const page = { route, zh, consoles: 0, peers: [], tabs: [], installers: [], paint: new Set() };
  ids.set(route, new Set());
  inspect(parse(html), page);
  for (const id of [...page.tabs, ...page.paint]) assert.ok(ids.get(route).has(id), route + " missing #" + id);
  assert.equal(html.match(/<h1[ >]/g)?.length, 1, route);
  if (route === "/404.html") return;
  assert.ok(!html.includes("starlight-theme-select"), route + " should use the shared light theme");
  assert.equal(page.other, mount + other, "Language switch on " + route);
  if (site) assert.equal(page.canonical, site + mount + route, "Canonical URL on " + route);
  if (zh) assert.ok(html.includes("站内搜索"), route);
  if (route === "/" || route === "/zh-cn/" || route.endsWith("/demo/")) {
    assert.ok(html.includes("© 2026 Chiho Sin") && html.includes("GPL-3.0-or-later"), route + " license");
  }
  if (route === "/" || route === "/zh-cn/") {
    assert.equal(page.consoles, 0, route);
    assert.ok(html.includes('class="deployment"') && html.includes("dashboard/#inspect"), route);
    const docs = mount + route + "docs/";
    const desktop = docs + "start/#channels";
    assert.equal(page.release, repository + "/releases" + (stable ? "/tag/" + stable : ""), route);
    assert.equal(page.install, "curl -fsSL https://labdock.chihosin.ink/install.sh | sh", route + " default installer");
    assert.deepEqual(page.installers, [
      ["macOS", "", desktop, "true"],
      ["Linux", "", desktop, "false"],
      ["OpenWrt", " -s -- --openwrt", docs + "openwrt/#prepare", "false"],
    ], route + " installer platform, channel or guide mismatch");
    for (const [, args, href] of page.installers) {
      const guide = href.slice(mount.length).split("#")[0];
      const source = readFileSync("src/content/docs" + guide.slice(0, -1) + ".md", "utf8");
      assert.ok(source.includes("\n" + page.install + args + "\n"), route + " install command differs from " + guide);
    }
    for (const svg of html.matchAll(/<svg[\s\S]*?<\/svg>/g)) {
      assert.doesNotMatch(svg[0], /ESP32|WROOM/i, route + " hardware artwork should be generic");
    }
  }
  if (route.endsWith("/demo/")) {
    assert.equal(page.consoles, 1, route);
    assert.deepEqual(page.peers, [["A","writer"], ["B","watch"]], route);
    for (const id of ["discover", "pair", "serial", "debug", "verify"]) {
      assert.ok(ids.get(route).has(id), route + " missing #" + id);
    }
  }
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
