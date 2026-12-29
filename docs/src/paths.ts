export const root = import.meta.env.BASE_URL.replace(/\/$/, "");
export const localeRoot = (zh: boolean) => root + (zh ? "/zh-cn" : "");

export function pageLocation(pathname: string) {
  const path = pathname.slice(root.length);
  const zh = path.startsWith("/zh-cn/");
  const route = zh ? path.slice("/zh-cn".length) : path;
  return { zh, route, prefix: localeRoot(zh), other: localeRoot(!zh) + route };
}
