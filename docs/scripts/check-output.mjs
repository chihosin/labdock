import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { parse } from "parse5";
import { repository } from "../content.config.mjs";
import { base, site, versions as editions } from "../site.config.mjs";

const origin = site ?? "https://preview.invalid";
const stable = process.env.STABLE_TAG;
const mount = base.slice(0, -1);
const output = process.env.DOCS_OUTPUT;
const ids = new Map();
const links = [];
for (const name of ["logo.svg", "logo-horizontal.svg", "logo-compact.svg", "install.sh"]) {
  assert.deepEqual(readFileSync(output + "/" + name), readFileSync("public/" + name), name);
}
const notices = readFileSync(output + "/notices.txt", "utf8");
for (const file of ["NOTICE.txt", "../LICENSE"]) {
  assert.ok(notices.includes(readFileSync(file, "utf8")), "Missing website notice " + file);
}

function textContent(node) {
  return node.value ?? (node.childNodes ?? []).map(textContent).join("");
}

function inspect(node, page) {
  const attr = Object.fromEntries((node.attrs ?? []).map(({name, value}) => [name, value]));
  const { route } = page;
  if (attr.id) ids.get(route).add(attr.id);
  if (node.tagName === "html") assert.equal(attr.lang, page.zh ? "zh-CN" : "en", route);
  if (attr["data-version"]) page.versions.push([attr["data-version"], attr.href, attr["aria-current"]]);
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

function inspectPage(route, zh, file, other, guide, edition) {
  const html = readFileSync(output + file, "utf8");
  const page = { route, zh, versions: [], consoles: 0, peers: [], tabs: [], installers: [], paint: new Set() };
  ids.set(route, new Set());
  const document = parse(html);
  inspect(document, page);
  for (const id of [...page.tabs, ...page.paint]) assert.ok(ids.get(route).has(id), route + " missing #" + id);
  assert.equal(html.match(/<h1[ >]/g)?.length, 1, route);
  if (route === "/404.html") return;
  assert.ok(!html.includes("starlight-theme-select"), route + " should use the shared light theme");
  assert.equal(page.other, mount + other, "Language switch on " + route);
  if (guide) {
    assert.deepEqual(page.versions, editions.map(({ id, path, anchors }) => [
      id, base + path + (guide in anchors ? guide.slice(1) : zh ? "zh-cn/docs/" : "docs/"),
      id === edition.id ? "page" : undefined,
    ]), "Version switch on " + route);
    for (const anchor of edition.anchors[guide]) assert.ok(ids.get(route).has(anchor), route + " missing #" + anchor);
    if (edition.path && /\/(start|openwrt)\/$/.test(guide)) {
      const command = edition.id === "main" ? "--channel main" : "/releases/download/" + edition.id + "/install.sh";
      assert.ok(textContent(document).includes(command), "Wrong installer on " + route);
    }
  }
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
      const source = readFileSync(output + "/../src/content/docs" + guide.slice(0, -1) + ".md", "utf8");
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

for (const route of ["/", "/demo/"]) {
  const chinese = "/zh-cn" + route;
  inspectPage(route, false, route + "index.html", chinese);
  inspectPage(chinese, true, chinese + "index.html", route);
}
inspectPage("/404.html", false, "/404.html");

for (const edition of editions) {
  const dir = output + "/" + edition.path;
  const routes = Object.keys(edition.anchors);
  for (const guide of routes) {
    const zh = guide.startsWith("/zh-cn/");
    const route = "/" + edition.path + guide.slice(1);
    const other = "/" + edition.path + (zh ? guide.slice(7) : "zh-cn" + guide);
    inspectPage(route, zh, route + "index.html", other, guide, edition);
  }
  for (const file of readdirSync(dir + "_astro").filter(name => name.endsWith(".css"))) {
    const css = readFileSync(dir + "_astro/" + file, "utf8");
    for (const [,url] of css.matchAll(/url\(["']?([^"')]+)["']?\)/g)) {
      if (!url.startsWith("#")) links.push([file, new URL(url, origin + base + edition.path + "_astro/" + file)]);
    }
  }
  if (site) {
    const sitemap = readFileSync(dir + "sitemap-0.xml", "utf8");
    const found = [...sitemap.matchAll(/<loc>([^<]+)<\/loc>/g)].map(m => m[1]);
    const paths = edition.path ? routes : [...routes, "/", "/demo/", "/zh-cn/", "/zh-cn/demo/"];
    const expected = paths.map(route => site + base + edition.path + route.slice(1));
    assert.deepEqual(found.sort(), expected.sort(), "Published page list for " + edition.id);
  }
  const { languages } = JSON.parse(readFileSync(dir + "pagefind/pagefind-entry.json", "utf8"));
  for (const code of ["en", "zh-cn"]) assert.equal(languages[code].page_count, routes.length / 2, edition.id + " " + code);
}

for (const [from, { origin: host, pathname, hash }] of links) {
  if (host !== origin) continue;
  assert.ok(pathname.startsWith(base), from + " escapes " + base + " via " + pathname);
  const target = decodeURIComponent(pathname.slice(mount.length));
  if (target.endsWith("/")) {
    assert.ok(ids.has(target), from + " links to missing " + target);
    if (hash) assert.ok(ids.get(target).has(decodeURIComponent(hash.slice(1))), from + " links to missing " + target + hash);
  } else {
    assert.ok(statSync(output + target).isFile(), from + " has missing asset " + target);
  }
}

console.log("Verified %d pages at %s, %d references and %d bilingual indexes.", ids.size, base, links.length, editions.length);
