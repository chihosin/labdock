import { repository } from "../content.config.mjs";

const release = /^v\d+\.\d+\.\d+$/;

export function editions(tags, latest) {
  const stable = [...new Set(tags)].filter(tag => release.test(tag))
    .sort((a, b) => b.localeCompare(a, "en", { numeric: true }));
  if (latest !== undefined && !stable.includes(latest)) {
    throw Error("GitHub Latest must be a published stable tag");
  }
  const current = latest ?? stable[0] ?? "main";
  return [...new Set([current, "main", ...stable])].map(id => ({
    id, path: id === current ? "" : "versions/" + id + "/",
  }));
}

// Keep the guides and their source references on the same revision. The
// unqualified public installer always follows Latest, even on an older page.
export function guideSource(source, { id, path }, home) {
  if (path) {
    source = source.replace(/\]\((?:\.\.\/)+(demo\/|#prompts)\)/g, "](" + home + "$1)");
  }
  if (id !== "main") {
    source = source.replaceAll(repository + "/blob/main/", repository + "/blob/" + id + "/")
      .replaceAll("git clone " + repository + ".git", "git clone --branch " + id + " " + repository + ".git");
  }
  if (!path) return source;

  const dev = id === "main";
  const name = dev ? "Main" : id;
  const url = dev ? repository + "/releases/tag/main-builds" : repository + "/releases/tag/" + id;
  return source
    .replace(/^curl -fsSL https:\/\/labdock\.chihosin\.ink\/install\.sh \| sh( -s -- --openwrt)?$/gm, (_, router) =>
      dev ? "curl -fsSL https://labdock.chihosin.ink/install.sh | sh -s -- --channel main" + (router ? " --openwrt" : "")
        : "curl -fsSL " + repository + "/releases/download/" + id + "/install.sh | sh" + (router ?? ""))
    .replaceAll("latest stable release on GitHub", name + " build on GitHub")
    .replaceAll("published stable release on GitHub", "published " + name + " build on GitHub")
    .replaceAll("获取最新稳定版", "获取 " + name + " 构建")
    .replaceAll("已有公开的稳定版", "已有公开的 " + name + " 构建")
    .replaceAll("](" + repository + "/releases)", "](" + url + ")")
    .replace(/ If you see `no stable release available`[^\n]+|如果看到 `no stable release available`[^\n]+/g, "");
}
