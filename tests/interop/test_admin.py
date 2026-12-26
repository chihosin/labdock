"""Exercise the local owner and the actual rpcd child without invoking procd."""

import json
import os
import socket
import subprocess
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

from test_service import BIN

ID = "serial-" + "0" * 20
ROOT = Path(__file__).resolve().parents[2] / "packaging/openwrt/luci/root"


class Admin(unittest.TestCase):
    @contextmanager
    def host(self, paired=False, extra=(), fixture=False):
        with subprocess.Popen(
            [
                BIN,
                "serve",
                "--bind",
                "127.0.0.1:0",
                "--state-dir",
                self.state,
                "--staging-dir",
                self.tmp,
                "--no-tui",
                "--local-admin",
                *(["--require-pairing"] if paired else []),
                *(["--fixture-only"] if fixture else ["--publish", ID]),
                *extra,
            ],
            stdout=subprocess.PIPE,
        ) as proc:
            try:
                self.address = json.loads(proc.stdout.readline())["endpoint"]
                self.assertEqual(self.socket.stat().st_mode & 0o777, 0o600)
                yield
            finally:
                proc.terminate()
                self.assertEqual(proc.wait(5), 0)
        self.assertFalse(self.socket.exists())

    def call(self, method="status", **kwargs):
        return json.loads(
            subprocess.check_output(
                [BIN, "rpcd", "--socket", self.socket, "call", method],
                input=json.dumps(kwargs).encode(),
                timeout=5,
            )
        )

    def network(self, op):
        host, port = self.address.split(":")
        with socket.create_connection((host, int(port)), timeout=4) as client:
            msg = json.dumps(
                {"v": 1, "op": op, "interface": ID, "controller": "test"}
            ).encode()
            client.sendall(len(msg).to_bytes(4, "big") + msg)
            with client.makefile("rb") as stream:
                return json.loads(stream.read(int.from_bytes(stream.read(4), "big")))

    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/tmp")))
        self.tmp = root / "tmp"
        self.tmp.mkdir(mode=0o700)
        self.state = root / "state"
        self.state.mkdir(mode=0o700)
        self.socket = self.tmp / "admin.sock"

        self.home = root / "workstation"
        self.enterContext(patch.dict(os.environ, XDG_STATE_HOME=str(self.home)))

    @contextmanager
    def pairing(self, home=None, name="lab"):
        with subprocess.Popen(
            [BIN, "--json", "pair", self.address, "--name", name, "--device", name],
            env=os.environ | {"XDG_STATE_HOME": str(home or self.home)},
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as proc:
            try:
                request = json.loads(proc.stdout.readline())
                self.assertEqual(request["event"], "pairing")
                yield request, proc
            finally:
                if proc.poll() is None:
                    proc.terminate()

    def approve(self):
        with self.pairing() as (req, proc):
            self.assertTrue(
                self.call(
                    "client",
                    action="approve",
                    revision=self.call()["revision"],
                    id=req["id"],
                    code=req["code"],
                )["ok"]
            )
            self.assertEqual(proc.wait(4), 0)
            return req["id"]

    def test_dashboard_operator(self):
        from test_terminal import Terminal

        with self.host():
            viewer = Terminal()
            initial = self.call()
            self.assertEqual(self.network("restart")["code"], "unsupported")
            with viewer.screen("--endpoint", self.address, "dashboard"):
                viewer.expect(b"READ ONLY")
                viewer.expect(b"Attached")
                viewer.expect(b"READ ONLY", b"pxye2")
                os.write(viewer.fd, b"q")
            self.assertEqual(initial["revision"], self.call()["revision"])
            self.approve()
            with viewer.screen("--profile", "lab", "dashboard"):
                viewer.expect(b"MANAGE")
                viewer.expect(b"Labels saved", b"ebench-A\tDevKit\r")
                self.assertEqual(
                    json.loads(subprocess.check_output([BIN, "list"], timeout=4))[
                        "interfaces"
                    ][0]["alias"],
                    "bench-A",
                )
                self.assertEqual(self.call()["interfaces"][0]["board"], "DevKit")
                viewer.expect(b"Pause USB device", b"p")
                paused = viewer.expect(b"Device paused", b"y")
                self.assertIn(b"Enable", paused.split(b"\x1b[H")[-1])
                self.assertEqual(
                    json.loads(subprocess.check_output([BIN, "list"], timeout=4))[
                        "interfaces"
                    ],
                    [],
                )
                self.assertEqual(self.network("serial")["code"], "pairing_required")
                viewer.expect(b"Enable")
                marker = self.state / "test.pending"
                marker.touch()
                viewer.expect(b"Restart LabDock", b"x")
                viewer.expect(b"Busy", b"y")
                self.assertEqual(self.call()["instance"], initial["instance"])
                marker.unlink()
                viewer.expect(b"Restart LabDock", b"x")
                viewer.expect(b"Service restarted", b"y")
                new = self.call()
                self.assertNotEqual(new["instance"], initial["instance"])
                self.assertFalse(new["interfaces"][0]["published"])
                self.assertEqual(new["interfaces"][0]["alias"], "bench-A")
                enabled = viewer.expect(b"Device enabled", b"py")
                self.assertIn(b"Pause", enabled.split(b"\x1b[H")[-1])
                viewer.expect(b"Edit labels", b"e")
                viewer.expect(b"MANAGE", b"\x1b")
                self.assertEqual(
                    json.loads(subprocess.check_output([BIN, "list"], timeout=4))[
                        "interfaces"
                    ][0]["alias"],
                    "bench-A",
                )
                os.write(viewer.fd, b"q")

    def test_dashboard_credential_and_conflicting_operator(self):
        from test_terminal import Terminal

        with self.host(paired=True):
            self.approve()
            initial = self.call()
            viewer = Terminal()
            args = ("--endpoint", self.address, "dashboard")
            file = self.home / "meshbus-labdock/hosts.json"
            self.assertEqual(file.stat().st_mode & 0o777, 0o600)
            saved = file.read_text()
            bad = json.loads(saved)
            bad["hosts"]["lab"]["secret"][1] ^= 1
            file.write_text(json.dumps(bad))
            with viewer.screen(*args):
                viewer.expect(b"STALE")
                self.assertNotIn(b"MANAGE", viewer.data)
                os.write(viewer.fd, b"q")
            file.write_text(saved)
            with viewer.screen(*args):
                viewer.expect(b"MANAGE")
                viewer.expect(b"Restart LabDock", b"x")
                viewer.expect(b"MANAGE", b"n")
                viewer.expect(b"Pause USB device", b"p")
                self.assertTrue(
                    self.call(
                        "alias", revision=initial["revision"], id=ID, value="new"
                    )["ok"]
                )
                viewer.expect(b"State changed", b"y")
                self.assertEqual(
                    json.loads(subprocess.check_output([BIN, "list"], timeout=4))[
                        "interfaces"
                    ][0]["alias"],
                    "new",
                )
                self.assertEqual(self.call()["instance"], initial["instance"])
                os.write(viewer.fd, b"q")

    def test_paired_computers_have_equal_access(self):
        from test_terminal import Terminal

        other = self.tmp / "other"

        def run(*args, home=self.home, ok=True):
            res = subprocess.run(
                [BIN, *args],
                check=False,
                env=os.environ | {"XDG_STATE_HOME": str(home)},
                capture_output=True,
                timeout=4,
            )
            self.assertEqual(res.returncode == 0, ok, res.stderr)
            return res.stdout if ok else res.stderr

        with self.host(paired=True):
            for op in ("list", "serial", "job", "debug_once", "upgrade", "dashboard"):
                self.assertEqual(self.network(op)["code"], "pairing_required")
            admin = self.approve()
            self.assertNotIn(b"secret", run("hosts"))
            self.assertIn(b"self_change", run("clients", "revoke", admin, ok=False))
            with self.pairing(other, "second") as (req, proc):
                uid = req["id"]
                self.assertIn(
                    b"wrong_code",
                    run(
                        "clients",
                        "approve",
                        uid,
                        "--code",
                        "incorrect",
                        ok=False,
                    ),
                )
                self.assertIn(req["code"].encode(), run("clients"))
                viewer = Terminal()
                with viewer.screen("dashboard"):
                    viewer.expect(b"MANAGE")
                    viewer.expect(b"4 Clients", b"4")
                    viewer.expect(req["code"].encode())
                    viewer.expect(b"approve", b"a")
                    viewer.expect(b"Client updated", b"y")
                    self.assertEqual(proc.wait(3), 0)
                    os.write(viewer.fd, b"q")
            self.assertEqual(json.loads(run("list", home=other))["event"], "inventory")
            # The ID is outside the fixed publication, even on a host with USB devices.
            missing = ("serial", "serial-" + "f" * 20, "--duration", "0.1")
            self.assertIn(b"not_found", run(*missing, home=other, ok=False))
            self.assertEqual(run("clients"), run("clients", home=other))
            self.assertNotIn(b'"role"', run("clients"))
            self.assertIn(admin.encode(), run("clients", home=other))
            run("clients", "revoke", uid)
            self.assertIn(b"unpaired", run("list", home=other, ok=False))
            run("unpair", "second", home=other)
            self.assertEqual(json.loads(run("hosts", home=other)), [])
            self.assertEqual(json.loads(run("list"))["event"], "inventory")
            with self.pairing(other, "third") as (req, proc):
                run("clients", "reject", req["id"])
                self.assertNotEqual(proc.wait(4), 0)
            self.assertEqual(len(json.loads(run("clients"))["clients"]), 1)

    def test_hostname_and_custom_pair_names(self):
        def cli(*args):
            return json.loads(
                subprocess.check_output([BIN, "--json", *args], timeout=5)
            )

        for server in [None, "开发机"]:
            with self.subTest(server=server):
                extra = ["--server-name", server] if server else []
                with self.host(paired=True, extra=extra):
                    expected = server or socket.gethostname()
                    args = ["--client-name", "工作站"] if server else []
                    with subprocess.Popen(
                        [BIN, "--json", "pair", self.address, *args],
                        stdout=subprocess.PIPE,
                    ) as proc:
                        try:
                            request = json.loads(proc.stdout.readline())
                            self.assertEqual(request["server_name"], expected)
                            self.assertEqual(request["profile"], expected)
                            client = "工作站" if server else socket.gethostname()
                            self.assertEqual(
                                self.call("clients")["clients"][0]["name"], client
                            )
                            self.assertTrue(
                                self.call(
                                    "client",
                                    action="approve",
                                    revision=self.call()["revision"],
                                    id=request["id"],
                                    code=request["code"],
                                )["ok"]
                            )
                            self.assertEqual(proc.wait(4), 0)
                        finally:
                            if proc.poll() is None:
                                proc.kill()
                    uid = request["id"]
                    (row,) = cli("hosts")
                    self.assertEqual(row["name"], expected)
                    self.assertEqual(row["client_name"], client)
                    self.assertEqual(row["server_name"], expected)
                    # Simulate an installation predating the name metadata.
                    path = self.home / "meshbus-labdock" / "hosts.json"
                    data = json.loads(path.read_bytes())
                    for field in ("client_name", "server_name"):
                        data["hosts"][expected].pop(field)
                    path.write_text(json.dumps(data))
                    self.assertEqual(
                        cli(
                            "pair",
                            self.address,
                            "--profile",
                            "office",
                            "--client-name",
                            "新名称",
                        )["id"],
                        uid,
                    )
                    self.assertEqual(cli("pair", self.address)["profile"], "office")
                    (row,) = cli("hosts")
                    self.assertTrue(row["default"])
                    self.assertEqual(row["client_name"], "新名称")
                    self.assertEqual(row["id"], uid)
                    self.assertEqual(
                        cli("--profile", "office", "clients")["clients"][0]["name"],
                        "新名称",
                    )
                    subprocess.check_call(
                        [BIN, "unpair", "office"], stdout=subprocess.DEVNULL, timeout=4
                    )

    def test_default_headless_state(self):
        with subprocess.Popen(
            [
                BIN,
                "serve",
                "--no-tui",
                "--require-pairing",
                "--bind",
                "127.0.0.1:0",
                "--publish",
                ID,
            ],
            stdout=subprocess.PIPE,
        ) as proc:
            try:
                ready = json.loads(proc.stdout.readline())
                self.assertEqual(ready["server_name"], socket.gethostname())
                state = self.home / "meshbus-labdock/host"
                self.assertTrue((state / "admin.sock").is_socket())
                self.assertEqual(state.stat().st_mode & 0o777, 0o700)
            finally:
                proc.terminate()
                proc.wait(5)

    def test_luci_revoke_and_pair_again_without_unpair(self):
        def pair(address):
            return subprocess.run(
                [BIN, "--json", "pair", address, "--name", "lab"],
                check=False,
                capture_output=True,
                timeout=4,
            )

        with self.host(paired=True):
            old = self.approve()
            profile = self.home / "meshbus-labdock" / "hosts.json"
            unchanged = profile.read_bytes()
            self.assertEqual(json.loads(pair(self.address).stdout)["id"], old)
            self.assertEqual(len(self.call("clients")["clients"]), 1)
            self.assertIn(b"another host", pair("127.0.0.1:1").stderr)
            self.assertTrue(
                self.call(
                    "client",
                    action="revoke",
                    revision=self.call()["revision"],
                    id=old,
                )["ok"]
            )
            with self.pairing() as (req, proc):
                self.assertTrue(
                    self.call(
                        "client",
                        action="reject",
                        revision=self.call()["revision"],
                        id=req["id"],
                    )["ok"]
                )
                self.assertNotEqual(proc.wait(4), 0)
            self.assertEqual(profile.read_bytes(), unchanged)
            new = self.approve()
            self.assertNotEqual(new, old)
            self.assertEqual(json.loads(pair(self.address).stdout)["id"], new)
            hosts = json.loads(subprocess.check_output([BIN, "hosts"], timeout=4))
            self.assertEqual(len(hosts), 1)
            self.assertEqual(hosts[0]["id"], new)
            self.assertTrue(hosts[0]["default"])
            self.assertEqual(profile.stat().st_mode & 0o777, 0o600)
            self.assertIn(
                new.encode(), subprocess.check_output([BIN, "clients"], timeout=4)
            )
        saved = profile.read_bytes()
        self.assertNotEqual(pair(self.address).returncode, 0)
        self.assertEqual(profile.read_bytes(), saved)

    def test_concurrent_requests_bind_code_to_id(self):
        with self.host(paired=True):
            with (
                self.pairing(self.tmp / "a", "duplicate") as (a, first),
                self.pairing(self.tmp / "b", "duplicate") as (b, second),
            ):
                pending = self.call("clients")
                self.assertEqual(len(pending["clients"]), 2)
                approval = {
                    "action": "approve",
                    "revision": pending["revision"],
                    "id": b["id"],
                }
                wrong = self.call("client", code=a["code"], **approval)
                self.assertEqual(wrong["error"], "wrong_code")
                self.assertTrue(self.call("client", code=b["code"], **approval)["ok"])
                self.assertEqual(second.wait(4), 0)
                self.assertIsNone(first.poll())
                replay = self.call("client", code=b["code"], **approval)
                self.assertFalse(replay["ok"])
                self.assertTrue(
                    self.call(
                        "client",
                        action="reject",
                        id=a["id"],
                        revision=self.call()["revision"],
                    )["ok"]
                )
                self.assertNotEqual(first.wait(4), 0)
            clients = self.call("clients")["clients"]
            self.assertEqual([row["id"] for row in clients], [b["id"]])
            self.assertNotIn("code", clients[0])

    def test_owner_pairing(self):
        from test_terminal import Terminal

        owner = Terminal()
        with owner.screen(
            "serve",
            "--state-dir",
            self.state,
            "--require-pairing",
            "--bind",
            "127.0.0.1:0",
            "--publish",
            ID,
        ):
            import re

            frame = owner.expect(ID.encode())
            self.address = re.search(rb"127\.0\.0\.1:\d+", frame)[0].decode()
            with self.pairing() as (req, proc):
                owner.expect(req["code"].encode(), b"4")
                owner.expect(b"approve", b"a")
                owner.expect(b"Client updated", b"y")
                self.assertEqual(proc.wait(4), 0)
            self.assertIn(
                req["id"].encode(), subprocess.check_output([BIN, "clients"], timeout=4)
            )
            owner.expect(b"draining", b"4q")
            os.write(owner.fd, b"q")

    def test_racing_edits_and_invalid_storage(self):
        file = self.state / "aliases.json"
        file.write_text(
            json.dumps({"version": 1, "aliases": {ID: "Old"}, "boards": {ID: "DevKit"}})
        )
        file.chmod(0o600)
        with self.host():
            revision = self.call()["revision"]
            names = ["A", "B"]
            with ThreadPoolExecutor(max_workers=2) as pool:
                replies = list(
                    pool.map(
                        lambda name: self.call(
                            "alias", id=ID, value=name, revision=revision
                        ),
                        names,
                    )
                )
            self.assertEqual(sorted(x["ok"] for x in replies), [False, True])
            self.assertEqual(
                next(x["error"] for x in replies if not x["ok"]), "conflict"
            )
            saved = names[next(i for i, x in enumerate(replies) if x["ok"])]
            labels = json.loads(file.read_bytes())
            self.assertEqual(labels["aliases"][ID], saved)
            self.assertEqual(labels["boards"][ID], "DevKit")
            file.write_text("broken")
            self.assertFalse(
                self.call(
                    "alias", id=ID, value="overwrite", revision=self.call()["revision"]
                )["ok"]
            )
            self.assertEqual(file.read_text(), "broken")
            self.assertEqual(self.network("list")["interfaces"][0]["alias"], saved)

    def test_console(self):
        with self.host(fixture=True):
            info = self.call()
            row = next(r for r in info["interfaces"] if r["id"] == "serial-00")

            def invoke(**data):
                return self.call("console", payload=json.dumps(data))

            start = {
                "id": row["id"],
                "binding": row["binding"],
                "instance": info["instance"],
            }
            self.assertEqual(
                invoke(**start, action="watch", session="old")["error"],
                "no_active_console",
            )
            self.assertEqual(
                invoke(**(start | {"binding": "expired"}), action="monitor")["error"],
                "identity",
            )
            a = invoke(**start, action="monitor")
            self.assertTrue(a["ok"], a)
            session = a["state"]["session"]
            b = invoke(**start, action="watch", session=session)
            self.assertTrue(b["ok"], b)

            def act(tab, action, **args):
                r = invoke(
                    token=tab["token"],
                    seq=tab["seq"],
                    epoch=tab["state"]["epoch"],
                    session=session,
                    action=action,
                    **args,
                )
                self.assertTrue(r["ok"], r)
                tab.update(r)
                return r

            def wait(tab, check):
                for _ in range(20):
                    if check(tab):
                        return
                    act(tab, "poll")
                self.fail(str(tab))

            act(a, "request")
            wait(a, lambda r: r["state"]["can_write"])
            act(b, "write", text="forbidden")
            wait(b, lambda r: any(e["event"] == "denied" for e in r["events"]))
            seq = a["seq"]
            act(a, "write", text="hello")
            self.assertEqual(
                invoke(
                    token=a["token"],
                    seq=seq,
                    session=session,
                    action="write",
                    text="bad",
                )["error"],
                "session_changed",
            )
            wait(b, lambda r: r.get("data") == "aGVsbG8=")
            act(b, "replay")
            wait(
                b,
                lambda r: any(
                    e["event"] == "history" and e["data"] == "aGVsbG8="
                    for e in r["events"]
                ),
            )
            act(b, "request")
            wait(a, lambda r: r["state"]["request_id"])
            act(a, "accept", request_id=a["state"]["request_id"])
            wait(b, lambda r: r["state"]["can_write"])
            act(b, "close")
            wait(a, lambda r: r["state"]["writer"] is None)
            act(a, "close")
            for _ in range(15):
                if not any(i["operation"] for i in self.call()["interfaces"]):
                    break
            else:
                self.fail("browser held UART")

    def test_owner(self):
        self.assertFalse(self.call()["running"])
        with self.host():
            info = self.call()
            rev = info["revision"]
            self.assertEqual(info["endpoint"], self.address)
            self.assertFalse(
                {"path", "grant", "identity", "serial_sha256"}
                & info["interfaces"][0].keys()
            )
            self.assertEqual(self.network("drain")["code"], "unsupported")
            self.assertEqual(self.call("stop", revision=rev)["error"], "drain_first")
            self.assertEqual(
                self.call("publish", revision=rev, ids='["other"]')["error"],
                "invalid",
            )
            self.assertFalse(
                self.call("alias", id="other", value="X", revision=rev)["ok"]
            )
            self.assertTrue(
                self.call("alias", id=ID, value="工作台", revision=rev)["ok"]
            )
            self.assertEqual(self.call("drain", revision=rev)["error"], "conflict")
            self.assertEqual(self.network("list")["interfaces"][0]["alias"], "工作台")
            self.assertTrue(
                self.call("publish", revision=self.call()["revision"], ids="[]")["ok"]
            )
            self.assertEqual(self.network("list")["interfaces"], [])
            self.assertEqual(self.network("serial")["code"], "not_found")
            last = self.call()["revision"]
        with self.host():
            info = self.call()
            self.assertNotEqual(info["revision"], last)
            self.assertFalse(info["interfaces"][0]["published"])
            self.assertTrue(
                self.call("publish", revision=info["revision"], ids=json.dumps([ID]))[
                    "ok"
                ]
            )
            self.assertEqual(self.network("list")["interfaces"][0]["alias"], "工作台")
            self.assertTrue(self.call("drain", revision=self.call()["revision"])["ok"])
            (self.state / "opaque.pending").touch()
            drained = self.call()
            self.assertTrue(drained["draining"])
            self.assertEqual(drained["pending"], 1)
            self.assertEqual(
                self.call("stop", revision=drained["revision"])["error"], "busy"
            )

    def test_upgrade_drain_rejects_pending_without_closing_admission(self):
        with self.host():
            pending = self.state / "new.pending"
            rev = self.call()["revision"]
            pending.touch()
            self.assertEqual(
                self.call("drain", revision=rev, idle_only=True)["error"], "busy"
            )
            self.assertFalse(self.call()["draining"])
            pending.unlink()
            self.assertTrue(self.call("drain", revision=rev, idle_only=True)["ok"])
            self.assertTrue(self.call()["draining"])

    def test_permissions(self):
        methods = json.loads(subprocess.check_output([BIN, "rpcd", "list"]))
        acl = json.loads(
            (ROOT / "usr/share/rpcd/acl.d/luci-app-meshbus-labdock.json").read_text()
        )["luci-app-meshbus-labdock"]
        self.assertEqual(acl["read"], {"ubus": {"meshbus.labdock": ["status"]}})
        self.assertEqual(
            set(acl["write"]["ubus"]["meshbus.labdock"]), set(methods) - {"status"}
        )
        self.assertEqual(
            set(methods),
            {
                "alias",
                "publish",
                "drain",
                "stop",
                "start",
                "status",
                "console",
                "client",
                "clients",
            },
        )
