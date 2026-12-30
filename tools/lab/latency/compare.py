"""Join two serial reports by payload end offset, without comparing clocks."""

import argparse
import json
from pathlib import Path
from uuid import UUID


def points(report):
    for window in report["windows"]:
        yield from window["events"]
    yield from report["recent"]


def compare(server, client):
    connection = server.get("connection")
    if (
        server["side"] != "server"
        or client["side"] not in ("pty", "tcp", "rfc2217")
        or not isinstance(connection, str)
        or connection != client.get("connection")
        or len(connection) != 36
        or UUID(connection).version != 4
    ):
        raise ValueError("expected matching per-open trace IDs on server and bridge")
    rows = {}
    for report, stages in (
        (
            server,
            {
                "serial_read": "input_gap_us",
                "fixture_echo": "echo_gap_us",
                "serial_written": "serial_write_us",
            },
        ),
        (
            client,
            {
                "data_ready": "arrival_gap_us",
                "local_written": "local_write_us",
                "write_built": "request_gap_us",
            },
        ),
    ):
        for event in points(report):
            if event["stage"] in stages:
                key = (event["direction"], event["offset"])
                row = rows.setdefault(key, {})
                row[stages[event["stage"]]] = event["wait_us"]
                if event["id"] is not None:
                    row["id"] = event["id"]
    for report, sent in ((server, "data_frame"), (client, "write_frame")):
        for window in [*report["windows"], {"events": report["recent"]}]:
            frame = None
            for event in window["events"]:
                stage = event["stage"]
                if stage == sent:
                    frame = stage
                elif stage == "network_written":
                    key = (event["direction"], event["offset"])
                    if frame and key in rows:
                        rows[key]["network_write_us"] = event["wait_us"]
                    frame = None
    acks = {e["id"]: e["wait_us"] for e in points(client) if e["stage"] == "ack"}
    for (direction, end), row in sorted(rows.items()):
        if direction == "tx" and row.get("id") in acks:
            row["ack_us"] = acks[row["id"]]
        yield {"direction": direction, "end": end, **row}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("server", type=Path)
    parser.add_argument("bridge", type=Path)
    args = parser.parse_args()
    try:
        for item in compare(
            json.loads(args.server.read_text()), json.loads(args.bridge.read_text())
        ):
            print(json.dumps(item))
    except ValueError as error:
        parser.error(str(error))
