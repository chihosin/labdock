"""Compare an interrupted ESP prefix job to an independent ROM observation offline."""

import argparse
import hashlib
import json
import re
from pathlib import Path
from uuid import UUID

from gates import digest, fingerprint, require


def classify(action, observed, image):
    old = action["previous_md5"]
    new = hashlib.md5(image).hexdigest()
    require(
        action["type"] == "esp_program"
        and action["target"] == observed["chip"]
        and action["target"] in ("esp32c3", "esp32s3")
        and observed["reset"] is True
        and observed["address"] == action["address"] == 0
        and observed["size"] == action["size"] == len(image)
        and 0 < len(image) <= 0x400000
        and len(image) % 4096 == 0
        and action["sha256"] == digest(image)
        and re.fullmatch("[0-9a-f]{32}", old)
        and old != new,
        "unconfirmed range or image",
    )
    require(observed["md5"] in (old, new), "unknown contents, preserve evidence")
    return "original" if observed["md5"] == old else "requested"


def interrupted_tail(original, low, high, observed):
    """Check a two-range cut confined to the lab image's erased padding.

    The ROM reports MD5 for the whole image, intact prefix and each range.
    Infer only an exact, unique prefix of 1 KiB ROM data blocks. This is
    evidence about contents, never a successful task or a resume offset.
    """
    start = len(original) - len(low) - len(high)
    require(
        len(original) <= 262144
        and start > 0
        and all(n > 0 and n % 4096 == 0 for n in (start, len(low), len(high)))
        and original[start:] == b"\xff" * (len(low) + len(high))
        and high != original[-len(high) :],
        "expected aligned test ranges in erased padding",
    )

    def md5(data):
        return hashlib.md5(data).hexdigest()

    base = original[:start]
    require(
        len(observed) == 4 and observed[1] == md5(base) and observed[3] == md5(high),
        "application or upper range mismatch",
    )
    matches = []
    for n in range(0, len(low) + 1, 1024):
        part = low[:n] + original[start + n : start + len(low)]
        if md5(part) == observed[2] and md5(base + part + high) == observed[0]:
            matches.append(n)
    require(
        len(matches) == 1 and 0 < matches[0] < len(low),
        "no unique partial write, preserve evidence",
    )
    return matches[0]


def check_observer(action, grant):
    expected = {"type": "esp_rom_reset", "size": action["size"]}
    if "address" in grant:
        expected["address"] = action["address"]
    if "wake_target" in grant:
        require(
            action["target"] in ("esp32c3", "esp32c6", "esp32s3"),
            "unsupported wake target",
        )
        expected["wake_target"] = action["target"]
    require(grant == expected, "wrong observation scope")


def verify(window, observer, image):
    def load(folder, name):
        return json.loads((folder / name).read_text())

    m = load(window, "manifest")
    job = str(UUID(m["grant"]))
    action = m["action"]
    serial = m["sel"].split()[-1]
    receipt = load(window / "receipts", job + ".json")
    board = receipt["interface"]
    grant, raw = (window / "archive").read_bytes().split(b"\n", 1)
    pending = json.loads(raw)
    require(
        pending["run"] == receipt["task_id"] == job
        and pending["operation"] == "program"
        and pending["instance_id"] == receipt["instance_id"]
        and pending["fingerprint"] == receipt["fingerprint"]
        and pending["serial_sha256"] == serial
        and pending["case_sha256"] == digest(grant + b"\n")
        and json.loads(grant)
        == {board: {"grant": job, "serial_sha256": serial, "action": action}},
        "request and grant disagree",
    )
    require(
        receipt["state"] == "interrupted"
        and receipt["strong_identity"] is True
        and receipt["managed_esp"] is True
        and receipt["target"] == receipt["options"]["target"] == action["target"]
        and receipt["options"]["erase_all"] is False
        and receipt["files"]
        == [
            {
                "format": "bin",
                "address": 0,
                "size": action["size"],
                "sha256": action["sha256"],
            }
        ]
        and board == "serial-" + digest(receipt["identity"].encode())[:20],
        "unexpected receipt",
    )
    fingerprint(
        receipt["options"] | {"interface": board, "files": receipt["files"]},
        pending["fingerprint"],
    )
    second = load(observer, "manifest")
    check_observer(action, second["action"])
    result = load(observer, "result")
    log = (observer / "log").read_text().splitlines()
    require(
        second["sel"].split()[-1] == serial
        and result["grant"] == second["grant"] != job
        and result["instance_id"]
        == json.loads(log[-4])["instance_id"]
        != receipt["instance_id"]
        and result["action"] == "rom-reset"
        and result["interface"] == "jtag-" + board.removeprefix("serial-")
        and result["released"] is True
        and json.loads(log[-3]) == result
        and log[-2:] == ["released", "clean"],
        "missing independent journal",
    )
    return classify(action, result["data"], image.read_bytes())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("window", "observer", "image"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    print(
        json.dumps(
            {
                "range": verify(args.window, args.observer, args.image),
                "task": "interrupted",
            }
        )
    )
