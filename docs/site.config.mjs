export function deployment(value) {
  if (!value) return { site: undefined, base: "/" };
  const url = new URL(value);
  if (!["http:", "https:"].includes(url.protocol) || url.search || url.hash || url.username || url.password) {
    throw Error("SITE_URL must be an HTTP(S) site URL without credentials, query or fragment");
  }
  return { site: url.origin, base: url.pathname.replace(/\/+$/, "") + "/" };
}

export const { site, base } = deployment(process.env.SITE_URL);
