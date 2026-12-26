import asyncio

from test_stream import FixtureService


class OriginalUI(FixtureService):
    async def test_real_ui_gap(self):
        import os
        import select
        import signal

        from meshbus.ui_session import RemoteBridge

        log = []
        bridge = RemoteBridge(self.address, "serial-12", 921600, log.append)
        try:
            path = await asyncio.to_thread(bridge.start)
            with os.fdopen(
                os.open(path, os.O_RDWR | os.O_NOCTTY), "r+b", buffering=0
            ) as port:
                port.write(b"echo\0\xff")
                self.assertTrue(select.select([port], [], [], 2)[0])
                self.assertEqual(port.read(6), b"echo\0\xff")
                other = RemoteBridge(self.address, "serial-12", 921600, log.append)
                with self.assertRaisesRegex(OSError, "busy"):
                    await asyncio.to_thread(other.start)
                self.service.send_signal(signal.SIGUSR2)
                self.assertTrue(await asyncio.to_thread(bridge.interrupted.wait, 2))
                with self.assertRaisesRegex(OSError, "reopen"):
                    bridge.check()
                # The gap event precedes the bridge's asynchronous PTY and
                # socket cleanup. A second cancellation can interrupt it.
                await asyncio.to_thread(bridge.thread.join, 2)
                self.assertFalse(bridge.thread.is_alive())
            async with asyncio.timeout(2):
                while True:
                    inventory = await self.client.request("list")
                    entry = next(
                        i for i in inventory["interfaces"] if i["id"] == "serial-12"
                    )
                    if not entry.get("controller"):
                        break
                    await asyncio.sleep(0.01)
        finally:
            bridge.close()
