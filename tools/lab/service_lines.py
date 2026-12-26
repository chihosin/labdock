"""Supervised R2-only check. Do not send UART data outside 115200 8N1."""

import asyncio
import json
import subprocess
import time

from gates import require
from meshbus_remote.client import Client
from meshbus_remote.protocol import close, receive, send
from service_serial import console_echo


async def configure(endpoint, instance, board, identity):
    client = Client(endpoint, "r2-lines")
    reader, writer = await client.stream(
        "serial",
        board,
        settings={"baudrate": 115200},
        expected_instance_id=instance,
        expected_identity=identity,
        close_on_gap=True,
    )
    confirmed = []
    try:
        initial = await receive(reader)
        require(
            initial["state"] == "connected"
            and initial["settings"]["baudrate"] == 115200,
            "unexpected profile",
        )
        for i, (baud, parity) in enumerate(
            [(460800, "N"), (921600, "N"), (2000000, "N"), (2400, "E"), (115200, "N")],
            1,
        ):
            await send(
                writer,
                op="configure",
                id=i,
                settings={"baudrate": baud, "parity": parity},
            )
            while True:
                reply = await receive(reader)
                if reply.get("event") == "data":
                    continue
                require(
                    reply.get("event") == "ack" and reply.get("id") == i,
                    "unconfirmed line change",
                )
                confirmed.append([baud, parity])
                break
        await send(writer, op="close")
    finally:
        await close(writer)
    return confirmed


def execute(binary, endpoint, instance, board):
    cli = [binary, "--endpoint", endpoint, "--json"]

    def inventory():
        inv = json.loads(subprocess.check_output([*cli, "list"], timeout=4))
        require(
            inv["instance_id"] == instance and inv["fixture_only"] is False,
            "wrong service",
        )
        (row,) = inv["interfaces"]
        require(
            row["id"] == board
            and row["strong_identity"] is True
            and row["state"] == "online"
            and row["identity"].startswith("6790:"),
            "wrong R2",
        )
        return row

    initial = inventory()
    require(initial["operation"] is None, "busy")
    console_echo(cli, board, 92)
    try:
        profiles = asyncio.run(
            asyncio.wait_for(
                configure(endpoint, instance, board, initial["identity"]), 12
            )
        )
    finally:
        for _ in range(20):
            row = inventory()
            require(row["identity"] == initial["identity"], "changed board")
            if row["operation"] is None:
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("lease retained")
        console_echo(cli, board, 93)
    return {"profiles": profiles, "echo_before_after": True}
