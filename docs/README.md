# LabDock website

The static Astro and Starlight site has an English root and a Simplified Chinese version under `/zh-cn/`. Both locales include the product page, the [shared serial console](src/components/bench/SharedConsole.astro) and searchable guides. The simulated terminals run locally in the browser. They require no credentials, firmware or hardware.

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
- Check the [project README](../README.md), [physical protocol](../engineering/protocol/physical.md) and installed command help when updating examples.
- Both locales share the [English screenshots](public/screenshots/). Keep captions and alt text in the guide's language. Link to the full image and use a narrow LuCI capture for smaller screens. Use paths relative to the published page so project-path builds work.
- The [homepage installer](src/components/Quick.astro) always uses [the public script](https://labdock.chihosin.ink/install.sh). Pages sets `STABLE_TAG` from GitHub Latest for the version badge. Without it, the badge shows that a stable release is pending. Preview a published badge locally with `SITE_URL=https://labdock.chihosin.ink/ STABLE_TAG=v0.1.0 npm run build`. Keep the installer commands identical in both builds and in the corresponding platform guides.
- The [home diagram](src/components/bench/Deployment.astro) links the workstation, bench, agent and dashboard guides. Keep deployment details on the overview page. Keep the [circuit artwork](src/components/bench/Circuit.astro) model-neutral and name supported targets in the guides.
- The [console model](src/components/bench/sharing.ts) follows shared input in the physical protocol. The [board diagram](src/components/bench/Connection.astro) shows which terminal holds input. Keep the prompt and status line aligned with the [example firmware](../tools/lab/s3-shell/). The console lab at `/demo/` retains `#discover`, `#pair`, `#serial`, `#debug` and `#verify` as guide links.
- [Workflow](src/components/Workflows.astro) headings open guides. The illustrations link to specific guide sections and replay on hover or focus. [Example prompts](src/components/AgentPrompts.astro) use illustrative replies. Check keyboard navigation, copying and localized guide links when changing them.
- Check the shared light theme on desktop and mobile. Switch platforms, copy the install command and check both installation links in each language. Transfer input between the terminals, compare the uptime, release input and search for `serial` and `共享串口`. To verify the CLI example without equipment, use the [synthetic service](../README.md#try-the-synthetic-service).

The terminal images show `labdock hosts` and Dashboard on a paired workstation running Main build `17d1c88`. The LuCI images use the matching OpenWrt view and Bootstrap theme with recorded `status` and `clients` responses from the same host. The [LuCI runtime check](../tools/lab/luci-runtime.cjs) shows how to render the view locally. For these captures, translate the Chinese labels into English in the local preview and mark the translation in the captions. Replace private addresses, names and IDs consistently before capture. Keep raw terminal output, RPC responses and pairing codes out of the site.

The [square icon](public/logo.svg), [horizontal wordmark](public/logo-horizontal.svg) and [compact lockup](public/logo-compact.svg) use self-contained SVG paths. The signal-orange L wraps around a sunflower-yellow D. Match the L and DOCK to `--accent`, the D in the icon to `--signal`, LAB to `--paper` and the shadows to `--ink` in the [site palette](src/styles/palette.css). The two wordmarks share seven letter paths and use separate shadow outlines for the single line and stacked layouts.

The site uses the shared display font and a checked-in Fusion Pixel subset for Chinese landing headings. After updating the headings, regenerate the subset from `docs/`.

```sh
cat content.config.mjs src/components/{Home,Workflows,AgentPrompts,Demo}.astro src/components/bench/{Deployment,SharedConsole}.astro | uv run --no-project --with 'fonttools[woff]==4.69.1' pyftsubset node_modules/@fontsource/fusion-pixel-12px-proportional-sc/files/*-extra-400-normal.woff2 --text-file=/dev/stdin --flavor=woff2 --output-file=src/styles/landing-sc.woff2
```

## GitHub Pages

To reproduce a project-path build, set the complete base URL for both build and preview.

```sh
export SITE_URL=https://chihosin.github.io/labdock/
npm run build
npm run preview
```

Open `/labdock/` or `/labdock/zh-cn/`. Unset `SITE_URL` and rebuild to preview at the root. The [output checker](scripts/check-output.mjs) verifies local assets, links, section anchors, language switches, the two console roles and both Pagefind indexes. It also checks canonical URLs and the sitemap when the public URL is set.

The [Documentation site workflow](../.github/workflows/pages.yml) verifies relevant changes and deploys from main to [labdock.chihosin.ink](https://labdock.chihosin.ink/). Site updates can run while package distribution is paused. Only describe a development channel as available after checking its public index and matching release assets. The [distribution guide](../packaging/README.md) covers index recovery.
