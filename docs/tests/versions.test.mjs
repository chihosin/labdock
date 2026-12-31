import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { editions, guideSource } from "../scripts/versions.mjs";

test("GitHub Latest owns existing URLs, excluding prereleases and sorting archives numerically", () => {
  const tags = ["v0.2.0", "v0.10.0", "v0.2.0", "main-builds", "v1.0.0-rc.1", "v0.9.0"];
  assert.deepEqual(editions(tags, "v0.2.0"), [
    { id: "v0.2.0", path: "" },
    { id: "main", path: "versions/main/" },
    { id: "v0.10.0", path: "versions/v0.10.0/" },
    { id: "v0.9.0", path: "versions/v0.9.0/" },
  ]);
  assert.equal(editions(tags)[0].id, "v0.10.0");
  assert.throws(() => editions(tags, "v0.3.0"), /Latest/);
  assert.deepEqual(editions([]), [{ id: "main", path: "" }]);
});

const [latest, main, previous] = editions(["v0.1.0", "v0.2.0"]);
for (const locale of ["", "zh-cn/"]) {
  test((locale || "en") + " installers, source and shared pages match the selected version", () => {
    const root = "/project/" + locale;
    const guide = (slug, edition) => guideSource(
      readFileSync("src/content/docs/" + locale + "docs/" + slug + ".md", "utf8"), edition, root);
    for (const id of ["start", "openwrt"]) {
      const options = id === "openwrt" ? " --openwrt" : "";
      assert.ok(guide(id, latest).includes("ink/install.sh | sh" + (options ? " -s --" : "") + options + "\n"));
      assert.ok(guide(id, main).includes("ink/install.sh | sh -s -- --channel main" + options + "\n"));
      assert.ok(guide(id, previous).includes("download/v0.1.0/install.sh | sh" + (options ? " -s --" : "") + options + "\n"));
      assert.doesNotMatch(guide(id, previous), /latest stable|最新稳定版|no stable release available|ink\/install.sh/);
    }
    assert.match(guide("start", latest), /git clone --branch v0\.2\.0 /);
    assert.match(guide("agent", previous), /blob\/v0\.1\.0\//);
    assert.ok(guide("agent", previous).includes("](" + root + "#prompts)"));
    assert.ok(guide("serial", main).includes("](" + root + "demo/)"));
  });
}
