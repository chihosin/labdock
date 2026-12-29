"""Publish verified development builds and export their Pages indexes."""

import argparse
import hashlib
import json
import os
import shutil
import re
import subprocess
import tempfile
import tomllib
from pathlib import Path

from release import ARCHES, ROLLING, ROOT, SYSTEMS, TAG, digest

REPO = "chihosin/labdock"
SITE = "https://labdock.chihosin.ink"
CHANNELS = ("main", "nightly")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def identify():
    env = os.environ
    event = env["GITHUB_EVENT_NAME"]
    branch = env["GITHUB_REF"] == "refs/heads/main"
    base = "v" + tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    require(TAG.fullmatch(base) and not ROLLING.fullmatch(base), "invalid package version")
    channel = ""
    if event == "push" and env["GITHUB_REF_TYPE"] == "tag":
        require(env["GITHUB_REF_NAME"] == base, "tag must match Cargo.toml")
        subprocess.run(["git", "merge-base", "--is-ancestor", env["GITHUB_SHA"], "origin/main"], check=True)
    elif branch and event == "push":
        channel = "main"
    elif branch and (event == "schedule" or (event == "workflow_dispatch" and env.get("NIGHTLY") == "true")):
        channel = "nightly"
    if channel:
        base = base.split("-")[0] + f"-{channel}.{env['GITHUB_RUN_ID']}.{env['GITHUB_RUN_ATTEMPT']}.g{env['GITHUB_SHA']}"
        require(ROLLING.fullmatch(base), "invalid development build")
    print(f"tag={base}")
    print(f"channel={channel}")


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)


def api(route, *args):
    output = gh("api", f"repos/{REPO}/{route}", *args)
    return json.loads(output) if output else None


def find_release(channel):
    releases = api("releases?per_page=100", "--paginate", "--slurp")
    matches = [r for page in releases for r in page if r["tag_name"] == f"{channel}-builds"]
    require(len(matches) <= 1, "duplicate rolling releases")
    if not matches:
        return None
    release = matches[0]
    require(release["prerelease"] and not release.get("immutable"), "expected mutable prerelease")
    return release


def assets(release):
    pages = api(f"releases/{release['id']}/assets?per_page=100", "--paginate", "--slurp")
    return {a["name"]: a for page in pages for a in page}


def names(tag):
    return {
        "install.sh", "SHA256SUMS", "LICENSE", "THIRD-PARTY-NOTICES.txt",
        f"labdock-{tag[1:]}-source.tar.gz",
        *(f"labdock-{system}-{arch}" for system in SYSTEMS for arch in ARCHES),
        *(f"labdock-openwrt-{arch}.tar.gz" for arch in ARCHES),
    }


def validate(tag, channel):
    match = ROLLING.fullmatch(tag)
    require(match and match[1] == channel, "wrong build identity")
    return match


def index(channel, release, files):
    tag = release["name"].removeprefix("LabDock ")
    validate(tag, channel)
    for name in names(tag):
        item = files[f"{tag}-{name}"]
        require(item["state"] == "uploaded" and item["size"] > 0 and
                re.fullmatch("sha256:[a-f0-9]{64}", item.get("digest") or ""), "incomplete release")
    checksum = files[f"{tag}-install.sh"]["digest"].removeprefix("sha256:")
    data = {"schema": 1, "version": tag[1:], "sha256": checksum}
    return json.dumps(data, separators=(",", ":")) + "\n"


def publish(tag, directory):
    env = os.environ
    channel = env["CHANNEL"]
    sha = env["GITHUB_SHA"]
    match = validate(tag, channel)
    require(env["GITHUB_REPOSITORY"] == REPO and env["GITHUB_REF"] == "refs/heads/main"
            and match[4] == sha and match[2] == env["GITHUB_RUN_ID"], "untrusted build")
    require({p.name for p in directory.iterdir()} == names(tag), "unexpected candidate contents")
    ref = f"{channel}-builds"
    if api("commits/main")["sha"] != sha:
        print("Skipped superseded commit", sha)
        return
    release = find_release(channel)
    title = f"LabDock {tag}"
    notes = (
        f"{channel.title()} build from [{sha[:12]}](https://github.com/{REPO}/commit/{sha}). "
        "This is a development prerelease.\n\n"
        f"    curl -fsSL {SITE}/install.sh | sh -s -- --channel {channel}\n\n"
        f"Or use `labdock update --channel {channel}`. "
        "The matching source, notices and checksums are included in the attachments."
    )
    if not release:
        gh("release", "create", ref, "--repo", REPO, "--draft", "--prerelease",
           "--latest=false", "--target", sha, "--title", title, "--notes", notes)
        release = find_release(channel)
    previous = validate(release["name"].removeprefix("LabDock "), channel)
    if tuple(map(int, previous.group(2, 3))) > tuple(map(int, match.group(2, 3))):
        print("Skipped superseded build", tag)
        return
    existing = assets(release)
    checks = {}
    with tempfile.TemporaryDirectory() as tmp:
        uploads = []
        for file in sorted(directory.iterdir()):
            item = Path(tmp) / f"{tag}-{file.name}"
            checks[item.name] = "sha256:" + digest(file)
            if item.name in existing:
                require(existing[item.name]["digest"] == checks[item.name], "conflicting upload")
            else:
                shutil.copyfile(file, item)
                uploads.append(str(item))
        if uploads:
            gh("release", "upload", ref, "--repo", REPO, *uploads)
    uploaded = assets(release)
    for name, expected in checks.items():
        require(uploaded[name]["digest"] == expected, "uploaded asset differs")
    if not release["draft"]:
        api(f"git/refs/tags/{ref}", "-X", "PATCH", "-f", f"sha={sha}", "-F", "force=true")
    gh("release", "edit", ref, "--repo", REPO, "--target", sha, "--title", title,
       "--notes", notes, "--prerelease", "--latest=false", "--draft=false")
    result = find_release(channel)
    require(not result["draft"] and result["name"] == title and api(f"commits/{ref}")["sha"] == sha,
            "rolling release promotion failed")
    print(index(channel, result, uploaded))


def export(directory):
    directory.mkdir(parents=True, exist_ok=True)
    for channel in CHANNELS:
        release = find_release(channel)
        if release and not release["draft"]:
            path = directory / f"{channel}.json"
            path.write_text(index(channel, release, assets(release)))
            print(f"{channel}={digest(path)}")


def retain():
    for channel in CHANNELS:
        deployed = os.environ.get(f"DEPLOYED_{channel.upper()}")
        if not deployed:
            continue
        release = find_release(channel)
        files = assets(release)
        expected = index(channel, release, files)
        require(not release["draft"] and hashlib.sha256(expected.encode()).hexdigest() == deployed, "index was superseded")
        require(gh_public(channel) == expected, "public index mismatch")
        current = validate(release["name"].removeprefix("LabDock "), channel)
        for name, item in files.items():
            old = ROLLING.match(name)
            if (old and old[1] == channel and name[old.end():] in {"-" + n for n in names(old[0])}
                    and tuple(map(int, old.group(2, 3))) < tuple(map(int, current.group(2, 3)))):
                api(f"releases/assets/{item['id']}", "-X", "DELETE")


def gh_public(channel):
    return subprocess.check_output(["curl", "-qfsSL", "--max-time", "30",
                                    f"{SITE}/channels/{channel}.json"], text=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("identify", "publish", "export", "retain"))
    parser.add_argument("--dir", type=Path, default=Path("dist"))
    args = parser.parse_args()
    if args.action == "identify":
        identify()
    elif args.action == "publish":
        publish(os.environ["TAG"], args.dir)
    elif args.action == "export":
        export(args.dir)
    else:
        retain()
