"""Check C3 programming or marker control against its journal and a fresh post-release observer."""

import argparse
import itertools
import json
import re
import struct
from pathlib import Path

from gates import digest, fingerprint, require


def check_step(data, outside):
    require(data["core"] == 0 and data["running"] is True, "C3 did not exit running")
    step = data["step"]
    before, after = step["a0"]
    require(
        step["pc"] == [0x420031DC, 0x420031E0]
        and step["cause"] == 4
        and step["ra"] == 0x420008BE
        and 0x3FC89720 <= step["sp"] < 0x3FC8A720
        and step["ram"] == [before]
        and 0 <= before <= 0xFFFFFFFF
        and after == (before + 1) % 2**32,
        "C3 marker mismatch",
    )
    return check_exit(data, outside)


def check_no_step(data, lost):
    step = data["step"]
    require(
        data["abandoned"] is lost
        and set(step) == {"held", "stepped", "detached"}
        and step["detached"] is True,
        "wrong C3 detach",
    )


def check_exit(data, outside):
    require(data["core"] == 0 and data["running"] is True, "C3 did not exit running")
    step = data["step"]
    watch = step["held"]
    require(
        watch == step["stepped"]
        and len(watch) == 4
        and all(0 <= v < 2**31 for v in watch[:3])
        and watch[3] & 0xC0000000 != 0,
        "C3 watchdog mismatch",
    )
    require(len(data["heartbeats"]) == 3, "missing C3 heartbeats")
    return check_heartbeats(data["heartbeats"], outside)


def check_heartbeats(inside, outside, command="Q"):
    magic, last = {"Q": (0x4333524D, 0), "V": (0x47525631, 0xABC01234)}[command]
    require(len(outside) == 32, "missing post-release replies")
    rows = [*inside, *struct.iter_unpack("<4I", outside)]
    for row in rows:
        require(
            len(row) == 4
            and row[0] == magic
            and row[3] == last
            and all(type(n) is int and 0 <= n < 2**32 for n in row),
            "wrong C3 heartbeat",
        )
    for a, b in itertools.pairwise(rows):
        require(a[1] + 1 == b[1] and a[2] != b[2], "reset or stalled C3")
    return rows[0][1], rows[-1][1]


def check_gdb(text, step):
    values = re.findall(r"^\$(\d+) = (0x[a-f\d]+|\d+)$", text, re.MULTILINE)
    expected = [
        step["pc"][0],
        step["ra"],
        step["sp"],
        step["a0"][0],
        step["pc"][1],
        step["a0"][1],
    ]
    require(
        [(int(i), int(x, 0)) for i, x in values] == list(enumerate(expected, 1)),
        "GDB register mismatch",
    )
    word = re.search(
        r"^0x3fc8b798(?: <heartbeat>)?:\s+(0x[\da-f]+)$", text, re.MULTILINE
    )
    require(word and [int(word[1], 16)] == step["ram"], "GDB RAM mismatch")
    require(
        "Cannot access memory" not in text
        and text.rstrip().endswith("(Remote target) detached]"),
        "GDB exit",
    )


def check_session(window, result):
    data = result["data"]
    require(data["abandoned"] is False, "abandoned C3 session")
    step = data["step"]
    if (window / "gdb").exists():
        check_gdb((window / "gdb").read_text(), step)
        return
    first, last, end = [
        json.loads(line) for line in (window / "native").read_text().splitlines()
    ]
    require(end == result and first["nonce"] != last["nonce"], "native result mismatch")
    for i, frame in enumerate((first, last)):
        regs = frame["registers"]
        require(
            frame["stop"] == i + 1
            and frame["core"] == 0
            and frame["target"] == "esp32c3"
            and frame["grant"] == result["grant"]
            and frame["instance_id"] == result["instance_id"]
            and regs[32] == frame["pc"] == step["pc"][i]
            and regs[10] == step["a0"][i]
            and regs[1] == step["ra"]
            and regs[2] == step["sp"]
            and frame["ram"] == (step["ram"] if i else []),
            "native C3 stop mismatch",
        )


def check_program(action, receipt, task, image, outside, command="Q"):
    require(
        action["type"] == "esp_program"
        and action["target"]
        == receipt["target"]
        == task["options"]["target"]
        == "esp32c3"
        and action["address"] == 0
        and action["size"] == len(image)
        and 0 < len(image) <= 0x400000
        and len(image) % 4096 == 0
        and action["sha256"] == digest(image)
        and re.fullmatch("[a-f0-9]{32}", action["previous_md5"])
        and task["files"]
        == [
            {"format": "bin", "address": 0, "size": len(image), "sha256": digest(image)}
        ]
        and task["options"]["erase_all"] is False
        and task["fixture_only"] is False
        and task["programmed"] is True
        and task["verification"] == "rom_md5"
        and task["id"] == receipt["task_id"]
        and task["state"] == receipt["state"] == "succeeded"
        and receipt["strong_identity"] is True
        and receipt["managed_esp"] is True
        and all(
            task[k] == receipt[k]
            for k in ("interface", "files", "options", "fingerprint")
        ),
        "wrong C3 write or receipt",
    )
    fingerprint(
        task["options"] | {"interface": task["interface"], "files": task["files"]},
        task["fingerprint"],
    )
    pair = check_heartbeats([], outside, command)
    require(pair == (1, 2), "expected first C3 replies")
    return pair


def check_pair(window, observer, command):
    def manifest(d):
        return json.loads((d / "manifest").read_text())

    m, other = manifest(window), manifest(observer)
    require(
        m["sel"] == other["sel"]
        and m["arm"] == other["arm"]
        and m["grant"] != other["grant"]
        and other["action"] == {"type": "serial", "count": 2, "command": command},
        "wrong C3 pair",
    )
    log = (window / "log").read_text().splitlines()
    post = (observer / "log").read_text().splitlines()
    journal = json.loads(log[-3])
    ready, fresh = json.loads(log[-4]), json.loads(post[-3])
    require(
        log[-2:] == post[-2:] == ["released", "clean"]
        and ready["fixture_only"] is fresh["fixture_only"] is False
        and ready["instance_id"] == journal["instance_id"] != fresh["instance_id"],
        "missing C3 journal or independent observer",
    )
    path, *_, serial = m["sel"].split()

    def device(line):
        (row,) = [
            r for r in json.loads(line)["interfaces"] if r["serial_sha256"] == serial
        ]
        require(
            row["strong_identity"] is True
            and row["path"] == "/dev/" + path
            and row["id"] == "serial-" + digest(row["identity"].encode())[:20],
            "wrong C3 device",
        )
        return row["identity"], row["id"]

    identity, board = device(log[-5])
    require(device(post[-4]) == (identity, board), "C3 changed after release")
    outside = (observer / "serial").read_bytes()
    return m, journal, ready, identity, board, outside


def verify(window, observer, image=None, *, command="Q"):
    m, journal, ready, identity, board, outside = check_pair(window, observer, command)
    if image is not None:
        task = json.loads((window / "result").read_text())
        require(
            journal["event"] == "task"
            and journal["task"] == task
            and task["id"] == m["grant"]
            and task["interface"] == board,
            "wrong C3 journal",
        )
        (file,) = (window / "receipts").glob("*.json")
        receipt = json.loads(file.read_text())
        require(
            file.stem == m["grant"]
            and receipt["identity"] == identity
            and receipt["instance_id"] == ready["instance_id"]
            and "{}:{}".format(*receipt["endpoint"]) == ready["endpoint"],
            "wrong C3 receipt",
        )
        return check_program(
            m["action"], receipt, task, image.read_bytes(), outside, command
        )
    lost = (window / "client_exit").is_file()
    result = journal if lost else json.loads((window / "result").read_text())
    require(
        m["action"] in ({"type": "c3_step"}, {"type": "c3_session"})
        and result == journal
        and result["interface"] == "jtag-" + board.removeprefix("serial-")
        and result["grant"] == m["grant"]
        and result["released"] is True
        and result["action"] == m["action"]["type"].removeprefix("c3_"),
        "wrong C3 debug result",
    )
    if lost or result["data"]["step"].get("detached"):
        require(result["action"] == "session", "expected session")
        check_no_step(result["data"], lost)
        if lost:
            stopped = json.loads((window / "stopped").read_text())
            inventory = json.loads((window / "released").read_text())
            (entry,) = [i for i in inventory["interfaces"] if i["id"] == board]
            require(
                inventory["instance_id"] == result["instance_id"]
                and entry["state"] == "online"
                and not entry.get("controller")
                and not entry.get("operation")
                and (window / "client_exit").read_text() == "-9",
                "unverified loss",
            )
        else:
            stopped, final = [
                json.loads(line)
                for line in (window / "native").read_text().splitlines()
            ]
            require(final == result, "detach receipt")
        require(
            stopped["target"] == "esp32c3"
            and stopped["core"] == 0
            and stopped["stop"] == 1
            and stopped["pc"] == 0x420031DC
            and stopped["grant"] == result["grant"]
            and stopped["instance_id"] == result["instance_id"],
            "wrong initial stop",
        )
        return check_exit(result["data"], outside)
    if result["action"] == "session":
        check_session(window, result)
    return check_step(result["data"], outside)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("window", type=Path)
    parser.add_argument("observer", type=Path)
    parser.add_argument("--image", type=Path)
    args = parser.parse_args()
    print(json.dumps({"sequence": verify(args.window, args.observer, args.image)}))
