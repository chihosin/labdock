import { readFileSync, writeFileSync } from "node:fs";

const dependencies = [
  "@fontsource-variable/space-grotesk",
  "@fontsource/fusion-pixel-12px-proportional-sc",
  "@fontsource/ibm-plex-mono",
  "@lucide/astro",
  "@astrojs/starlight",
];
const fusionLicense = readFileSync("node_modules/@fontsource/fusion-pixel-12px-proportional-sc/LICENSE");
if (!fusionLicense.equals(readFileSync("src/styles/LICENSE-fusion-pixel.txt"))) {
  throw Error("Update the checked-in Fusion Pixel notice when changing the font dependency.");
}
const licenses = dependencies.map(name => name + "\n" + readFileSync("node_modules/" + name + "/LICENSE", "utf8"));
writeFileSync("public/notices.txt", [readFileSync("NOTICE.txt", "utf8"), ...licenses, readFileSync("../LICENSE", "utf8")].join("\n\n"));
