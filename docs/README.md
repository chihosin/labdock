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

Use `npm run dev` to edit the working copy. Use `npm run build` and `npm run preview` to test the version menu and search. Only `dist/` is intended for hosting. The build includes the [project license](../LICENSE), [attribution](NOTICE.txt) and font licenses in `notices.txt`.

## Documentation versions

| Edition | English | 简体中文 | Guide source |
| --- | --- | --- | --- |
| Latest stable | `/docs/` | `/zh-cn/docs/` | GitHub Latest tag |
| Development | `/versions/main/docs/` | `/versions/main/zh-cn/docs/` | Current checkout |
| Previous stable | `/versions/v0.1.0/docs/` | `/versions/v0.1.0/zh-cn/docs/` | Corresponding release tag |

The [Pages workflow](../.github/workflows/pages.yml) reads published stable releases from GitHub and refreshes the site when a release is published. Each older stable release gets its own path. Drafts, prereleases and rolling builds are excluded. The Main guide tracks the branch and may be ahead of the latest published Main binary.

The [builder](scripts/build.mjs) reads bilingual Markdown and screenshots from each tag and uses the current theme. It builds separate Pagefind indexes. The homepage and console lab are shared. [Version-specific links and commands](scripts/versions.mjs) pin source references to release tags, select Main for development and use the exact installer for archived releases. When changing installer examples, check all three editions in both languages.

Local builds use the highest numeric stable tag available in the checkout. Without tags they preview the working copy alone. To reproduce a specific published set, fetch the tags and run the following from `docs/`.

```sh
STABLE_TAG=v0.2.0 STABLE_TAGS="v0.2.0 v0.1.0" npm run build
```

Switch versions on the serial bridge page at `#transport`. The menu preserves the language and section when present, drops missing sections and falls back to the localized guide index for missing pages. The v0.1.0 guide has no QUIC section. Search results should stay within the selected version and language.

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
- The [homepage installer](src/components/Quick.astro) always uses [the public script](https://labdock.chihosin.ink/install.sh). The version badge and the default guides use the same stable tag. Keep the installer commands identical on the homepage and in the latest stable platform guides.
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

Open `/labdock/` or `/labdock/zh-cn/`. Unset `SITE_URL` and rebuild to preview at the root. The [output checker](scripts/check-output.mjs) verifies local assets, links, section anchors, language switches, the two console roles and both Pagefind indexes for each edition. It also checks canonical URLs and the sitemap when the public URL is set.

The [Documentation site workflow](../.github/workflows/pages.yml) verifies relevant changes and deploys from main to [labdock.chihosin.ink](https://labdock.chihosin.ink/). Site updates can run while package distribution is paused. Only describe a development channel as available after checking its public index and matching release assets. The [distribution guide](../packaging/README.md) covers index recovery.
