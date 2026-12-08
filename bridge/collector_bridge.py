#!/usr/bin/env python3
"""M2: bounded, read-only consumption of the existing collector's live gzip files.

No exchange connections, archive copies, order routes or AI calls. Only a compact
atomic snapshot is written to the bot state directory. Observations use local
receive time, not exchange-time candles; complete exchange capture is unproven.
"""
import argparse
from collections import deque
from datetime import datetime, timedelta, timezone
import json
import math
import os
from pathlib import Path
import re
import time
import zlib

NS = 1_000_000_000
MINUTE = 60 * NS
FRAMES = (1, 5, 15, 60, 240)
LANES = {"BTCUSD": ("delta", "delta_backup"),
         "ETHUSD": ("eth_delta", "eth_delta_backup")}
MAX_LINE = 1_048_576
MAX_OUTPUT = 262_144
MAX_INPUT = 32_768


class Segment:
    """Incrementally decompress one append-only gzip member with bounded work."""
    def __init__(self, path):
        self.path = path
        self.inode = path.stat().st_ino
        self.offset = 0
        self.pending = b""
        self.line = b""
        self.decoder = zlib.decompressobj(31)

    def poll(self):
        stat = self.path.stat()
        if stat.st_ino != self.inode or stat.st_size < self.offset:
            raise ValueError("archive replaced or truncated")
        if not self.pending:
            with self.path.open("rb") as file:
                file.seek(self.offset)
                self.pending = file.read(MAX_INPUT)
                self.offset += len(self.pending)
        if not self.pending:
            return []
        if self.decoder.eof:
            raise ValueError("unexpected bytes after gzip member")
        data = self.decoder.decompress(self.pending, MAX_OUTPUT)
        self.pending = self.decoder.unconsumed_tail
        if self.decoder.unused_data:
            raise ValueError("unexpected extra gzip member")
        chunks = (self.line + data).split(b"\n")
        self.line = chunks.pop()
        if len(self.line) > MAX_LINE or any(len(x) > MAX_LINE for x in chunks):
            raise ValueError("oversize collector event")
        if self.decoder.eof and self.line:
            raise ValueError("incomplete event in sealed archive")
        return [json.loads(x) for x in chunks if x]

    @property
    def complete(self):
        return self.decoder.eof and not self.pending and not self.line


def ema(values, period):
    if len(values) < period:
        return None
    value = sum(values[:period]) / period
    for price in values[period:]:
        value += (price - value) * 2 / (period + 1)
    return value


def wilder(values, period):
    if len(values) < period:
        return None
    value = sum(values[:period]) / period
    for item in values[period:]:
        value = (value * (period - 1) + item) / period
    return value


class Frame:
    def __init__(self, minutes):
        self.minutes = minutes
        self.bars = deque(maxlen=60)
        self.pending = []

    def add(self, candle):
        stamp = candle[0]
        bucket = stamp // self.minutes
        if self.pending and self.pending[0][0] // self.minutes != bucket:
            self.pending.clear()
        if not self.pending and stamp % self.minutes:
            return  # Do not publish partial aligned bars.
        self.pending.append(candle)
        if len(self.pending) == self.minutes:
            rows = self.pending
            self.bars.append((stamp + 1, rows[0][1], max(x[2] for x in rows),
                              min(x[3] for x in rows), rows[-1][4]))
            self.pending = []

    def features(self):
        rows = list(self.bars)
        closes = [x[4] for x in rows]
        changes = [b - a for a, b in zip(closes, closes[1:])]
        up = wilder([max(0, x) for x in changes], 14)
        down = wilder([max(0, -x) for x in changes], 14)
        rsi = None if up is None or down is None else (
            50 if up == down == 0 else 100 if down == 0 else 100 - 100 / (1 + up / down))
        ranges = [max(b[2]-b[3], abs(b[2]-a[4]), abs(b[3]-a[4]))
                  for a, b in zip(rows, rows[1:])]
        e20, e50 = ema(closes, 20), ema(closes, 50)
        trend = None if e20 is None or e50 is None else (
            "bullish" if e20 > e50 else "bearish" if e20 < e50 else "flat")
        return {"minutes": self.minutes, "closed_bars": len(rows),
                "last_close_ns": rows[-1][0] * MINUTE if rows else None,
                "ema20": e20, "ema50": e50, "rsi14": rsi,
                "atr14": wilder(ranges, 14), "trend": trend}


class Market:
    def __init__(self, symbol, lane):
        self.symbol, self.lane = symbol, lane
        self.last_event = 0
        self.reset()

    def reset(self):
        self.frames = [Frame(n) for n in FRAMES]
        self.candle = None
        self.first_partial = True
        self.price = None
        self.last_trade = 0

    def ingest(self, row, run):
        if row.get("schema") != 2 or row.get("source") != self.lane or row.get("run_id") != run:
            raise ValueError("unexpected collector provenance")
        stamp = row["recv_ns"]
        if type(stamp) is not int or stamp < self.last_event or stamp <= 0:
            raise ValueError("invalid receive timestamp")
        self.last_event = stamp
        kind = row.get("kind")
        if kind in ("connection", "disconnect", "invalid_window", "subscription_warning"):
            self.reset()
            return
        if kind != "ws_raw":
            return
        message = json.loads(row["raw"])
        if not isinstance(message, dict) or message.get("type") != "trades":
            return
        if message.get("sy") != self.symbol:
            raise ValueError("wrong trade symbol")
        price = float(message["p"])
        if not math.isfinite(price) or price <= 0:
            raise ValueError("invalid trade price")
        minute = stamp // MINUTE
        if self.candle and minute > self.candle[0]:
            if minute != self.candle[0] + 1:
                self.reset()  # Explicit gap; do not synthesize missing candles.
            else:
                if not self.first_partial:
                    for frame in self.frames:
                        frame.add(self.candle)
                self.first_partial = False
                self.candle = None
        if self.candle is None:
            self.candle = [minute, price, price, price, price]
        else:
            self.candle[2] = max(self.candle[2], price)
            self.candle[3] = min(self.candle[3], price)
            self.candle[4] = price
        self.price, self.last_trade = price, stamp

    def snapshot(self, now, status_ns, healthy):
        fresh = (healthy and 0 <= now-status_ns <= 45*NS
                 and self.last_trade > 0 and 0 <= now-self.last_trade <= 15*NS)
        return {"schema": 1, "symbol": self.symbol, "source": self.lane,
                "generated_ns": now, "collector_status_ns": status_ns,
                "last_trade_ns": self.last_trade,
                "status": "observing" if fresh else "unavailable",
                "price": self.price if fresh else None,
                "frames": [f.features() for f in self.frames]}


def read_health(root, symbol, lane, now):
    with (root / "collector_status.json").open("rb") as fp:
        raw = fp.read(MAX_LINE + 1)
    if len(raw) > MAX_LINE:
        raise ValueError("oversize collector status")
    status = json.loads(raw)
    stamp, run = status["timestamp_ns"], status["run_id"]
    if status["schema"] != 3 or type(stamp) is not int or not 0 <= now-stamp <= 45*NS:
        raise ValueError("stale or unknown collector status")
    if not isinstance(run, str) or not re.fullmatch(r"[0-9]+-[0-9]+", run):
        raise ValueError("invalid run id")
    coverage = status["coverage" if symbol == "BTCUSD" else "eth_coverage"]
    lane_status = coverage["lanes"][lane]
    healthy = lane_status["connected"] is True and lane_status["fresh"] is True
    return stamp, run, healthy


def segments(root, lane, run, now):
    day = datetime.fromtimestamp(now/NS, timezone.utc).date()
    result = []
    for date in (day-timedelta(days=1), day):
        folder = root / lane / date.isoformat()
        result.extend(folder.glob(f"??-??-{run}.jsonl.gz"))
    return sorted(result)


def atomic_snapshot(directory, snapshot):
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / ("market-" + snapshot["symbol"] + ".json")
    tmp = path.with_suffix(".tmp")
    with tmp.open("w", encoding="utf-8") as fp:
        json.dump(snapshot, fp, allow_nan=False, separators=(",", ":"))
    os.replace(tmp, path)


class Bridge:
    def __init__(self, root, output, symbol, lane):
        if lane not in LANES[symbol]:
            raise ValueError("lane and symbol mismatch")
        if output.resolve().is_relative_to(root.resolve()):
            raise ValueError("state must be outside collector directory")
        self.root, self.output = root, output
        self.symbol, self.lane = symbol, lane
        self.market = Market(symbol, lane)
        self.run, self.segment = None, None

    def step(self, now):
        stamp, run, healthy = read_health(self.root, self.symbol, self.lane, now)
        if run != self.run:
            self.market = Market(self.symbol, self.lane)
            self.segment = None
            self.run = run
        paths = segments(self.root, self.lane, run, now)
        if not paths:
            raise ValueError("no current collector archive")
        if self.segment is None:
            self.segment = Segment(paths[-1])
        elif self.segment.path not in paths:
            raise ValueError("active archive disappeared")
        elif self.segment.complete:
            i = paths.index(self.segment.path)
            if i + 1 < len(paths):
                self.segment = Segment(paths[i+1])
        for row in self.segment.poll():
            self.market.ingest(row, run)
        atomic_snapshot(self.output, self.market.snapshot(now, stamp, healthy))

    def fail(self, now):
        self.market = Market(self.symbol, self.lane)
        self.run, self.segment = None, None
        atomic_snapshot(self.output, self.market.snapshot(now, 0, False))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--collector-root", type=Path, default=Path("/var/lib/btc-market-data"))
    parser.add_argument("--state-dir", type=Path, default=Path("./state"))
    parser.add_argument("--symbol", choices=LANES, default="BTCUSD")
    parser.add_argument("--lane")
    args = parser.parse_args()
    bridge = Bridge(args.collector_root, args.state_dir, args.symbol,
                    args.lane or LANES[args.symbol][0])
    while True:
        now = time.time_ns()
        try:
            bridge.step(now)
        except (OSError, ValueError, KeyError, TypeError, OverflowError, zlib.error) as error:
            bridge.fail(now)
            print("collector bridge unavailable:", type(error).__name__, flush=True)
        time.sleep(1)


if __name__ == "__main__":
    main()
