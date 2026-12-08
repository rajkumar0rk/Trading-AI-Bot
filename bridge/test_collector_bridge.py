import gzip
import json
from pathlib import Path
import tempfile
import unittest

from collector_bridge import Bridge, Frame, Market, MINUTE, NS, Segment


def trade(stamp, price, symbol="BTCUSD"):
    return {"schema": 2, "source": "delta", "run_id": "1-2",
            "recv_ns": stamp, "kind": "ws_raw",
            "raw": json.dumps({"type": "trades", "sy": symbol, "p": str(price)})}


class Tests(unittest.TestCase):
    def test_live_flush_and_seal(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "live.gz"
            with gzip.open(path, "wb") as fp:
                fp.write(json.dumps(trade(NS, 100)).encode() + b"\n")
                fp.flush()
                reader = Segment(path)
                self.assertEqual(len(reader.poll()), 1)
                self.assertFalse(reader.complete)
                self.assertEqual(reader.poll(), [])
                fp.write(json.dumps(trade(2*NS, 101)).encode() + b"\n")
                fp.flush()
                self.assertEqual(len(reader.poll()), 1)
            self.assertEqual(reader.poll(), [])
            self.assertTrue(reader.complete)

    def test_no_partial_or_missing_candles(self):
        m = Market("BTCUSD", "delta")
        for minute in range(1, 5):
            m.ingest(trade(minute*MINUTE, 100+minute), "1-2")
        self.assertEqual(len(m.frames[0].bars), 2)
        self.assertEqual(len(m.frames[1].bars), 0)
        m.ingest(trade(9*MINUTE, 120), "1-2")
        self.assertEqual(len(m.frames[0].bars), 0)
        self.assertIsNone(m.frames[0].features()["ema20"])
        m.ingest({"schema": 2, "source": "delta", "run_id": "1-2",
                  "recv_ns": 9*MINUTE+1, "kind": "disconnect"}, "1-2")
        self.assertIsNone(m.price)

    def test_aligned_frames_and_indicators(self):
        f = Frame(5)
        for i in range(302):
            f.add([i, 100+i, 101+i, 99+i, 100+i])
        x = f.features()
        self.assertEqual(x["closed_bars"], 60)
        self.assertEqual(x["last_close_ns"], 300*MINUTE)
        self.assertEqual(x["rsi14"], 100)
        self.assertEqual(x["trend"], "bullish")
        self.assertIsNotNone(x["atr14"])

    def test_stale_and_wrong_symbol(self):
        m = Market("BTCUSD", "delta")
        m.ingest(trade(100*NS, 100), "1-2")
        self.assertEqual(m.snapshot(101*NS, 100*NS, True)["status"], "observing")
        self.assertEqual(m.snapshot(116*NS, 100*NS, True)["status"], "unavailable")
        self.assertEqual(m.snapshot(101*NS, 100*NS, False)["status"], "unavailable")
        with self.assertRaises(ValueError):
            m.ingest(trade(102*NS, 100, "ETHUSD"), "1-2")

    def test_no_collector_writes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "collector"
            root.mkdir()
            with self.assertRaises(ValueError):
                Bridge(root, root/"state", "BTCUSD", "delta")
            bridge = Bridge(root, Path(tmp)/"state", "BTCUSD", "delta")
            with self.assertRaises(FileNotFoundError):
                bridge.step(100*NS)
            bridge.fail(100*NS)
            self.assertEqual(list(root.iterdir()), [])
            self.assertEqual(json.loads((Path(tmp)/"state"/"market-BTCUSD.json").read_text())["status"],
                             "unavailable")


if __name__ == "__main__":
    unittest.main()
