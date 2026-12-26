"""Optional, isolated west adapter. The SDK must register only one labdock."""

import argparse
import os
import subprocess
from pathlib import Path

from west.commands import WestCommand


class LabDock(WestCommand):
    def __init__(self):
        super().__init__(
            "labdock",
            "Access selected hardware",
            "Run an explicitly selected LabDock binary.",
            accepts_unknown_args=True,
        )

    def do_add_parser(self, parser_adder):
        parser = parser_adder.add_parser(self.name, add_help=False)
        parser.add_argument("arguments", nargs=argparse.REMAINDER)
        return parser

    def do_run(self, args, unknown_args):
        binary = Path(os.getenv("LABDOCK_BINARY", ""))
        if not binary.is_absolute() or not binary.is_file():
            self.die("LABDOCK_BINARY must name an absolute executable path")
        try:
            # The executable name alone is shared with unrelated tools.
            help_text = subprocess.check_output(
                [binary, "--help"], text=True, timeout=3
            )
            if not help_text.startswith("LabDock · Remote hardware access\n"):
                self.die("incompatible LabDock executable")
            os.execv(binary, [str(binary), *unknown_args, *args.arguments])
        except (OSError, subprocess.SubprocessError) as exc:
            self.die(str(exc))
