"""Offline checks and deterministic data for the private C6 lab fixture."""

import argparse
import hashlib
import json
import struct
import zlib
from pathlib import Path

from elftools.elf.elffile import ELFFile
from gates import digest, require


def block(seq):
    data = struct.pack("<4sI", b"RMT1", seq) + hashlib.shake_128(
        struct.pack("<I", seq)
    ).digest(52)
    return data + struct.pack("<I", zlib.crc32(data))


def ram():
    return b"".join(
        struct.pack("<I", 0xC6000000 ^ (i * 0x9E3779B9 & 0xFFFFFFFF))
        for i in range(16384)
    )


def validate_marker(data):
    require(data == bytes.fromhex("1305150067800000"), "expected addi a0,a0,1 and ret")


def validate_image(data):
    require(24 < len(data) <= 4 << 20 and len(data) % 16 == 0, "invalid image size")
    require(
        data[0] == 0xE9 and data[12:14] == b"\r\0" and data[3] >> 4 == 2,
        "wrong image target or flash size",
    )
    require(data[1] == 2 and data[23] == 0, "unexpected simple boot header")
    offset = 24
    checksum = 0xEF
    for _ in range(data[1]):
        require(offset + 8 <= len(data), "missing segment header")
        addr, size = struct.unpack_from("<II", data, offset)
        offset += 8
        require(
            0x40800000 <= addr < addr + size <= 0x40880000
            and offset + size <= len(data),
            "invalid RAM segment",
        )
        for byte in data[offset : offset + size]:
            checksum ^= byte
        offset += size
    end = offset | 15
    require(end < len(data) and data[end] == checksum, "bad ROM checksum")


def inspect(directory):
    image = (directory / "zephyr.bin").read_bytes()
    validate_image(image)
    path = directory / "zephyr.elf"
    with path.open("rb") as f:
        elf = ELFFile(f)
        require(
            elf["e_machine"] == "EM_RISCV" and elf.elfclass == 32 and elf.little_endian,
            "expected RV32",
        )
        require(
            elf["e_entry"] == int.from_bytes(image[4:8], "little"), "entry mismatch"
        )
        table = elf.get_section_by_name(".symtab")
        symbols = {}
        for name in (
            "main",
            "pump",
            "observe",
            "step_marker",
            "ram_words",
            "heartbeat",
            "counts",
            "reset_cause",
            "reset_status",
        ):
            (symbol,) = table.get_symbol_by_name(name) or []
            start, size = symbol["st_value"], symbol["st_size"]
            section = elf.get_section(symbol["st_shndx"])
            offset = start - section["sh_addr"]
            require(
                0 <= offset < offset + size <= section["sh_size"],
                "symbol outside section",
            )
            if name == "step_marker":
                code = section.data()[offset : offset + size]
                validate_marker(code)
                require(image.count(code) >= 1, "missing instruction in packed image")
            if name == "ram_words":
                require(
                    size == 65536
                    and section["sh_type"] == "SHT_NOBITS"
                    and section["sh_flags"] & 3 == 3
                    and 0x40800000 <= start < start + size <= 0x40880000,
                    "invalid RAM fixture",
                )
            symbols[name] = dict(address=hex(start), size=size)
    return dict(
        elf_sha256=digest(path.read_bytes()),
        image_sha256=digest(image),
        bytes=len(image),
        expected_ram_sha256=digest(ram()),
        symbols=symbols,
        hardware_qualified=False,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    print(json.dumps(inspect(parser.parse_args().directory), indent=2))
