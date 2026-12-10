#!/usr/bin/env python3
"""Read existing collector archives; verify L2 sequence and CRC before emitting quotes."""
import argparse
import json
import math
from pathlib import Path
import time
import zlib
from collector_bridge import LANES, NS, Segment, read_health, segments


class Book:
    def __init__(self, symbol):
        self.symbol = symbol
        self.reset()

    def reset(self):
        self.asks, self.bids, self.seq = {}, {}, None
        self.continuous = False

    def apply(self, levels, changes):
        if not isinstance(changes, list):
            raise ValueError("invalid levels")
        for row in changes:
            if not isinstance(row, list) or len(row) != 2:
                raise ValueError("invalid level")
            p, s = map(str, row)
            if not math.isfinite(float(p)) or float(p) <= 0 or not math.isfinite(float(s)) or float(s) < 0:
                raise ValueError("invalid price or size")
            if float(s) == 0:
                levels.pop(p, None)
            else:
                levels[p] = s
        if len(levels) > 10000:
            raise ValueError("book level bound exceeded")

    def update(self, msg):
        if msg.get("sy") != self.symbol:
            raise ValueError("wrong symbol")
        seq, crc = int(msg["seq"]), int(msg["cs"])
        if msg.get("action") == "snapshot":
            self.reset()
        elif msg.get("action") != "update" or self.seq is None or seq != self.seq + 1:
            raise ValueError("book sequence unavailable")
        self.apply(self.asks, msg["a"])
        self.apply(self.bids, msg["b"])
        asks = sorted(self.asks.items(), key=lambda x: float(x[0]))
        bids = sorted(self.bids.items(), key=lambda x: -float(x[0]))
        if not asks or not bids or float(bids[0][0]) >= float(asks[0][0]):
            raise ValueError("empty or crossed book")
        fmt = lambda xs: ",".join(f"{p}:{s}" for p, s in xs[:10])
        if zlib.crc32((fmt(asks)+"|"+fmt(bids)).encode()) & 0xffffffff != crc:
            raise ValueError("book CRC mismatch")
        self.seq = seq
        return float(bids[0][0]), float(asks[0][0])


class Feed:
    def __init__(self, root, symbol, lane):
        if lane not in LANES[symbol]:
            raise ValueError("lane mismatch")
        self.root, self.symbol, self.lane = root, symbol, lane
        self.book = Book(symbol)
        self.run, self.segment, self.last = None, None, 0

    def poll(self, now):
        _, run, healthy = read_health(self.root, self.symbol, self.lane, now)
        if run != self.run:
            self.book.reset()
            self.segment = None
            self.run = run
        paths = segments(self.root, self.lane, run, now)
        if not paths:
            raise ValueError("no archive")
        if self.segment is None:
            self.segment = Segment(paths[-1])
        elif self.segment.path not in paths:
            raise ValueError("archive disappeared")
        elif self.segment.complete:
            i = paths.index(self.segment.path)
            if i+1 < len(paths):
                self.segment = Segment(paths[i+1])
        for row in self.segment.poll():
            if row.get("schema") != 2 or row.get("run_id") != run or row.get("source") != self.lane:
                raise ValueError("provenance mismatch")
            if row.get("kind") in ("connection","disconnect","invalid_window","subscription_warning"):
                self.book.reset()
                continue
            if row.get("kind") != "ws_raw":
                continue
            msg = json.loads(row["raw"])
            if not isinstance(msg, dict) or msg.get("type") != "ob_updates":
                continue
            try:
                bid, ask = self.book.update(msg)
            except (ValueError, KeyError, TypeError, OverflowError):
                self.book.reset()
                continue
            stamp = row["recv_ns"]
            if type(stamp) is not int or stamp <= self.last or not healthy or not 0 <= time.time_ns()-stamp <= 5*NS:
                self.book.continuous = False
                continue
            self.last = stamp
            yield {"quote":{"symbol":self.symbol,"observed_ns":stamp,"bid":bid,"ask":ask,"decision_id":None},
                   "continuous":self.book.continuous}
            self.book.continuous = True


def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--collector-root",type=Path,default=Path("/var/lib/btc-market-data"))
    parser.add_argument("--symbol",choices=LANES,default="BTCUSD")
    parser.add_argument("--lane")
    args=parser.parse_args()
    feed=Feed(args.collector_root,args.symbol,args.lane or LANES[args.symbol][0])
    while True:
        try:
            for item in feed.poll(time.time_ns()):
                print(json.dumps(item,separators=(",",":"),allow_nan=False),flush=True)
        except (OSError,ValueError,KeyError,TypeError,OverflowError,zlib.error) as error:
            # Never publish a quote from a broken or stale book.
            feed.book.reset()
            feed.run,feed.segment=None,None
            import sys
            print("paper quote feed unavailable:",type(error).__name__,file=sys.stderr,flush=True)
        time.sleep(0.1)


if __name__=="__main__":
    main()
