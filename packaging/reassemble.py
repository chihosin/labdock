"""Recover a candidate from one trusted Actions run without rebuilding or publishing."""

import os
import subprocess
import sys
from pathlib import Path


def validate(run, jobs, tag):
    from channels import REPO, require
    from release import ARCHES, ROLLING, SYSTEMS, TAG

    require(run["head_repository"]["full_name"] == REPO
            and run["path"] == ".github/workflows/release.yml"
            and run["event"] in ("push", "schedule", "workflow_dispatch")
            and TAG.fullmatch(tag), "unexpected build origin or version")
    sha = run["head_sha"]
    rolling = ROLLING.fullmatch(tag)
    if rolling:
        require(run["head_branch"] == "main" and rolling[4] == sha
                and int(rolling[2]) == run["id"]
                and int(rolling[3]) == run["run_attempt"]
                and (rolling[1] == "main") == (run["event"] == "push"),
                "wrong rolling build")
    else:
        require(run["event"] == "push" and run["head_branch"] == tag, "expected a version tag")
        actual = subprocess.check_output(["git", "rev-parse", f"refs/tags/{tag}^{{commit}}"], text=True)
        require(actual.strip() == sha, "tag moved")
    expected = {f"labdock-{system}-{arch}" for system in SYSTEMS for arch in ARCHES}
    passed = {j["name"].split(", ")[-1].removesuffix(")") for j in jobs
              if j["name"].startswith("build (") and j["conclusion"] == "success"
              and j["head_sha"] == sha and j["run_attempt"] == run["run_attempt"]}
    require(expected == passed, "missing successful build job")
    return sha


def prepare(run_id, tag):
    from channels import api, require
    from sources import LINUX_HOSTS

    require(run_id.isascii() and run_id.isdecimal(), "expected numeric run ID")
    route = f"actions/runs/{run_id}"
    sha = validate(api(route), api(route + "/jobs")["jobs"], tag)
    subprocess.run(["git", "merge-base", "--is-ancestor", sha, "HEAD"], check=True)
    Path("source-sha").write_text(sha)
    with open(os.environ["GITHUB_ENV"], "a") as env:
        print("LINUX_HOSTS=" + " ".join(LINUX_HOSTS), file=env)


def assemble(tag):
    # Use the source commit's installer, package layout, patches and license rules.
    sys.path.insert(0, str(Path.cwd() / "packaging"))
    import release
    import sources

    source = Path("../binaries")
    for arch in release.ARCHES:
        for system in release.SYSTEMS:
            if tag[1:].encode() not in (source / f"labdock-{system}-{arch}").read_bytes():
                raise ValueError("unexpected executable version")
    if not hasattr(sources, "LINUX_HOSTS"):
        sources.TARGETS += tuple(os.environ["LINUX_HOSTS"].split())
    release.assemble(source, Path("dist"), os.environ["GITHUB_REPOSITORY"], tag)


if __name__ == "__main__":
    if sys.argv[1:] == ["--assemble"]:
        assemble(os.environ["TAG"])
    else:
        prepare(os.environ["RUN_ID"], os.environ["TAG"])
