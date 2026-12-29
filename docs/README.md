# LabDock website

The static Astro and Starlight site has an English root and a Simplified Chinese version under `/zh-cn/`. Both locales include the product page, the [interactive bench](src/components/bench/Player.astro) and searchable guides. The bench runs locally in the browser. It illustrates the workstation, OpenWrt host and ESP32-S3 with SVG and uses no device credentials, live serial traces or hardware connections.

## Run locally

Use Node.js 24–26 with npm. Run these commands from `docs/`.

```sh
npm ci
npm test
npm run check
npm run build
npm run preview
```

Use `npm run dev` to edit pages. To exercise search, serve the production build with `npm run preview`. Only `dist/` is intended for hosting. The build includes the [project license](../LICENSE), [attribution](NOTICE.txt) and font licenses in `notices.txt`.

## Verify the CLI examples

Build LabDock from this checkout using the [local build instructions](../README.md#local-build-on-linux-or-macos). From `docs/`, run the optional check against that binary.

```sh
npm run check:cli -- ../target/release/labdock
```

The [checker](scripts/check-cli.mjs) compares commands and flag names in the English shell examples with local help. It starts a loopback fixture under a temporary home directory and checks the inventory, the exact ping transcript and a saved summary. It never runs commands copied from Markdown. Physical actions still need review against the implementation and protocol.

## Edit content

- Add each guide to [the navigation](content.config.mjs) and both the [English](src/content/docs/docs/) and [Chinese](src/content/docs/zh-cn/docs/) collections. Use relative links and identical explicit heading anchors, including any targets of links from the homepage. Tests compare the navigation, anchors, fenced examples and link destinations.
- Check the [project README](../README.md), [physical protocol](../engineering/protocol/physical.md) and installed command help when updating examples. The home badge reads the package version from [Cargo.toml](../Cargo.toml) until GitHub has a Latest stable release. Preview the published badge and installer with `STABLE_TAG=v0.1.0 npm run build`.
- The [timeline](src/components/bench/stages.ts) maps each six-second step to a command, guide section, camera and callout. Coordinates use the 680 × 424 view box in [Bench.astro](src/components/bench/Bench.astro). The home preview loops the five steps in a wide view. Select a step to pause and focus. The full demo accepts `#discover`, `#pair`, `#serial`, `#debug` and `#verify`. Deep links and reduced-motion visits start paused.
- [Workflow](src/components/Workflows.astro) headings open guides. The illustrations link to specific demo steps and replay on hover or focus. [Example prompts](src/components/AgentPrompts.astro) use illustrative replies. Check keyboard navigation, copying and localized guide links when changing them.
- Check the shared light theme on desktop and mobile. Seek in both directions, switch languages during a step, follow the guide link, copy a quick command and search for `serial` and `共享串口`. To verify the CLI example without equipment, use the [synthetic service](../README.md#try-the-synthetic-service).

The [square icon](public/logo.svg), [horizontal wordmark](public/logo-horizontal.svg) and [compact lockup](public/logo-compact.svg) use self-contained SVG paths. The signal-orange L wraps around a sunflower-yellow D. Match the L and DOCK to `--accent`, the D in the icon to `--signal`, LAB to `--paper` and the shadows to `--ink` in the [site palette](src/styles/palette.css). The two wordmarks share seven letter paths and use separate shadow outlines for the single line and stacked layouts.

The site uses the shared display font and a checked-in Fusion Pixel subset for Chinese landing headings. After updating the headings, regenerate the subset from `docs/`.

```sh
cat content.config.mjs src/components/{Home,Workflows,AgentPrompts,Demo}.astro src/components/bench/stages.ts | uv run --no-project --with 'fonttools[woff]==4.69.1' pyftsubset node_modules/@fontsource/fusion-pixel-12px-proportional-sc/files/*-extra-400-normal.woff2 --text-file=/dev/stdin --flavor=woff2 --output-file=src/styles/landing-sc.woff2
```

## GitHub Pages

To reproduce a project-path build, set the complete base URL for both build and preview.

```sh
export SITE_URL=https://chihosin.github.io/labdock/
npm run build
npm run preview
```

Open `/labdock/` or `/labdock/zh-cn/`. Unset `SITE_URL` and rebuild to preview at the root. The [output checker](scripts/check-output.mjs) verifies local assets, links, section anchors, language switches, demo steps and both Pagefind indexes. It also checks canonical URLs and the sitemap when the public URL is set.

The [Documentation site workflow](../.github/workflows/pages.yml) checks relevant changes. The verified site deploys on relevant pushes to main, successful main and nightly builds and stable publication. To redeploy manually, select `publish` on main. The [distribution guide](../packaging/README.md) covers index recovery.
