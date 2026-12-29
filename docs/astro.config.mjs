import { defineConfig } from "astro/config";
import starlight from "@astrojs/starlight";
import { satteri } from "@astrojs/markdown-satteri";
import { site, base } from "./site.config.mjs";
import { groups } from "./content.config.mjs";

export default defineConfig({
  output: "static",
  site, base,
  trailingSlash: "always",
  markdown: { processor: satteri({ features: { headingAttributes: true } }) },
  vite: { build: { assetsInlineLimit: 0 } },
  integrations: [
    starlight({
      title: "LabDock",
      disable404Route: true,
      expressiveCode: { defaultProps: { wrap: true } },
      favicon: "/logo.svg",
      defaultLocale: "root",
      locales: {
        root: { label: "English", lang: "en" },
        "zh-cn": { label: "简体中文", lang: "zh-CN" },
      },
      customCss: ["./src/styles/site.css"],
      components: {
        Header: "./src/components/Header.astro",
        MobileMenuFooter: "@astrojs/starlight/components/LanguageSelect.astro",
        PageTitle: "./src/components/PageTitle.astro",
        ThemeProvider: "./src/components/ThemeProvider.astro",
      },
      sidebar: groups.map(([label, zh, pages]) => ({
        label, translations: { "zh-CN": zh },
        items: pages.map(([id, label, chinese]) => ({
          slug: id === "index" ? "docs" : "docs/" + id, label, translations: { "zh-CN": chinese },
        })),
      })),
    }),
  ],
});
