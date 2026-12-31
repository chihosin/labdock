import { readFileSync } from "node:fs";

export function deployment(value) {
  if (!value) return { site: undefined, base: "/" };
  const url = new URL(value);
  if (!["http:", "https:"].includes(url.protocol) || url.search || url.hash || url.username || url.password) {
    throw Error("SITE_URL must be an HTTP(S) site URL without credentials, query or fragment");
  }
  return { site: url.origin, base: url.pathname.replace(/\/+$/, "") + "/" };
}

export const { site, base } = deployment(process.env.SITE_URL);

/** @type {{ id: string, path: string, anchors: Record<string, string[]> }[]} */
export const versions = process.env.DOCS_MANIFEST
  ? JSON.parse(readFileSync(process.env.DOCS_MANIFEST, "utf8")) : [];
export const editionPath = process.env.DOCS_PATH ?? "";
export const home = zh => base + (zh ? "zh-cn/" : "");
const current = versions.find(version => version.path === editionPath);
export const hasGuide = slug => !current || (slug === "index" ? "/docs/" : "/docs/" + slug + "/") in current.anchors;
