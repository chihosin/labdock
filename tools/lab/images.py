"""Build a sparse synthetic image and measure an isolated local preparation."""

import json
import os
import platform
import struct
import subprocess
import time

from gates import require


def make_elf(path, size, offset=128, address=4096):
    with path.open("wb") as stream:
        stream.write(
            struct.pack(
                "<16sHHIIIIIHHHHHH",
                b"\x7fELF\x01\x01\x01",
                2,
                40,
                1,
                address,
                52,
                256,
                0,
                52,
                32,
                1,
                40,
                3,
                1,
            )
        )
        stream.write(struct.pack("<8I", 1, offset, address, address, 4, 4, 5, 4))
        stream.seek(128)
        stream.write(b"test")
        names = b"\0.shstrtab\0.debug_info\0"
        stream.seek(192)
        stream.write(names)
        stream.seek(296)
        stream.write(struct.pack("<10I", 1, 3, 0, 0, 192, len(names), 0, 0, 1, 0))
        stream.write(struct.pack("<10I", 11, 1, 0, 0, 4096, size - 4096, 0, 0, 1, 0))
        stream.truncate(size)


async def images(binary, out):
    require(platform.system() in ("Linux", "Darwin"), "unknown ru_maxrss unit")
    samples = []
    expected = [
        dict(
            address=4096,
            size=4,
            sha256="9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
        )
    ]
    path = out / "fixture.elf"
    config = out / "case.json"
    config.write_text(
        json.dumps(
            dict(
                case="B01A", fixture="image", image=str(path), profile="S", run=out.name
            )
        )
    )
    for size in (2 << 20, 128 << 20):
        make_elf(path, size)
        dest = out / f"image-{size}"
        started = time.monotonic()
        with (
            (out / f"stdout-{size}.json").open("xb") as stdout,
            subprocess.Popen(
                [binary, "lab", "run", "--case-file", config, "--out", dest],
                env={"PATH": "", "HOME": str(out)},
                stdout=stdout,
                cwd=out,
            ) as proc,
        ):
            while True:
                pid, status, usage = os.wait4(proc.pid, os.WNOHANG)
                if pid:
                    proc.returncode = os.waitstatus_to_exitcode(status)
                    break
                if time.monotonic() - started > 15:
                    proc.kill()
                    raise TimeoutError("image preparation timeout")
                time.sleep(0.001)
            require(proc.returncode == 0, "builder failed")
        report = json.loads((dest / "record.json").read_bytes())
        require(
            report["segments"] == expected and report["hardware_qualified"] is False,
            "segment mismatch",
        )
        samples.append(
            dict(
                size=size,
                rss_bytes=usage.ru_maxrss
                * (1024 if platform.system() == "Linux" else 1),
                cpu_seconds=usage.ru_utime + usage.ru_stime,
                elapsed_seconds=time.monotonic() - started,
                segments=report["segments"],
            )
        )
        path.unlink()
    return dict(
        samples=samples,
        summary=dict(
            max_rss_bytes=max(x["rss_bytes"] for x in samples),
            rss_change_bytes=samples[-1]["rss_bytes"] - samples[0]["rss_bytes"],
        ),
    )
