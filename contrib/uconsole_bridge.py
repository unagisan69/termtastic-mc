#!/usr/bin/env python3
"""Start a local MeshCore TCP companion from an existing meshcore-uconsole setup."""

import argparse
from contextvars import ContextVar
import fcntl
import hashlib
import importlib.machinery
import importlib.util
import json
import os
from pathlib import Path
import signal
import sqlite3
import sys
import tempfile
import threading
import time

RADIO_SETTINGS = (
    "bus_id", "cs_id", "cs_pin", "gpio_chip", "reset_pin", "busy_pin", "irq_pin",
    "en_pins", "txen_pin", "rxen_pin", "use_gpiod_backend", "use_dio2_rf",
    "use_dio3_tcxo", "is_waveshare", "frequency", "bandwidth",
    "spreading_factor", "coding_rate", "tx_power", "preamble_length",
)


def install_channel_clear_handler(bridge):
    wire_persistence = bridge._wire_channel_persistence

    def wire_channels(companion, log):
        wire_persistence(companion, log)
        set_channel = companion.set_channel

        def set_or_clear(slot, name, key):
            # openHop 1.1.3 stores a blank channel unless remove_channel is used.
            if not name and not any(key):
                return companion.remove_channel(slot)
            return set_channel(slot, name, key)

        companion.set_channel = set_or_clear

    bridge._wire_channel_persistence = wire_channels


def install_radio_observation_handler(bridge):
    """Report received repeats suppressed by openHop's duplicate filter."""
    wire_rx = bridge._wire_rx_log_push

    def wire_radio(companion, server, log):
        wire_rx(companion, server, log)
        dispatcher = getattr(getattr(companion, "node", None), "dispatcher", None)
        send_packet = getattr(companion, "_send_packet", None)
        enqueue = getattr(server, "_enqueue_frame", None)
        if not dispatcher or not send_packet or not enqueue or not hasattr(dispatcher, "add_raw_packet_subscriber"):
            log.info("Radio observation unavailable with this companion version")
            return

        channel_send = ContextVar("termtastic_channel_send", default=None)
        recent = {}
        send_text = companion.send_channel_message

        async def observe_send_text(slot, text, timestamp=None, **kwargs):
            token = channel_send.set((slot, timestamp, text) if timestamp is not None else None)
            try:
                return await send_text(slot, text, timestamp=timestamp, **kwargs)
            finally:
                channel_send.reset(token)

        async def observe_send_packet(packet, *args, **kwargs):
            key = channel_send.get()
            if key is None or packet.get_payload_type() != 5:
                return await send_packet(packet, *args, **kwargs)
            payload = bytes(packet.get_payload())
            now = time.monotonic()
            for old in [item for item, (_, started) in recent.items() if now - started >= 300]:
                del recent[old]
            if len(recent) >= 128:
                recent.pop(next(iter(recent)))
            entry = key, now
            recent[payload] = entry
            accepted = False
            try:
                accepted = await send_packet(packet, *args, **kwargs)
                return accepted
            finally:
                if not accepted and recent.get(payload) == entry:
                    recent.pop(payload, None)

        async def observe_receive(packet, _raw, _analysis):
            payload = bytes(packet.get_payload())
            packet_type = packet.get_payload_type()
            hops = packet.get_path_hash_count()
            if packet_type == 5 and packet.is_route_flood() and hops and (entry := recent.pop(payload, None)):
                (slot, timestamp, text), started = entry
                if time.monotonic() - started < 300:
                    enqueue(b"\xf0TMC\x01" + bytes([slot]) + timestamp.to_bytes(4, "little") + text.encode())
            elif packet_type == 4 and not hops and len(payload) >= 32:
                snr = max(-128, min(127, round((packet.get_snr() or 0) * 4)))
                rssi = max(-128, min(127, round(packet.rssi or 0)))
                enqueue(b"\xf0TMC\x02" + payload[:32] + bytes([snr & 255, rssi & 255]))

        companion.send_channel_message = observe_send_text
        companion._send_packet = observe_send_packet
        dispatcher.add_raw_packet_subscriber(observe_receive)

    bridge._wire_rx_log_push = wire_radio


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bridge", type=Path, help="Path to meshterm-spi-bridge")
    parser.add_argument("--port", type=int, default=5000)
    parser.add_argument("--channel", action="append", help="Import only this channel, repeatable")
    parser.add_argument("--managed", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not 1 <= args.port <= 65535:
        parser.error("Port must be in the range 1–65535")

    home = Path.home()
    state = Path(os.environ.get("XDG_STATE_HOME") or home / ".local/state")
    db_path = state / "meshcore-uconsole/meshcore.db"
    if not db_path.is_file():
        parser.error(f"MeshCore uConsole settings database is missing at {db_path}")

    with sqlite3.connect(db_path.as_uri() + "?mode=ro", uri=True) as db:
        settings = dict(db.execute("SELECT key, value FROM settings"))
        rows = db.execute(
            "SELECT name, secret, region_scope FROM channel_secrets ORDER BY name COLLATE NOCASE"
        ).fetchall()

    def channel_name(name):
        return name.lstrip("#").casefold()

    requested = {channel_name(name) for name in args.channel or ()}
    channels = []
    found = set()
    for name, secret, region in rows:
        normalized = channel_name(name)
        if requested and normalized not in requested:
            continue
        found.add(normalized)
        if region:
            if normalized in requested:
                parser.error(f"{name} uses a region scope. Use an already configured TCP companion for it.")
            print(f"Skipping scoped channel {name!r}", file=sys.stderr)
            continue
        try:
            valid_key = len(bytes.fromhex(secret)) == 16
        except ValueError:
            valid_key = False
        if not valid_key:
            parser.error(f"Invalid key format for {name!r}")
        channels.append({"idx": len(channels), "name": name, "secret": secret})

    for key in RADIO_SETTINGS:
        if key in settings:
            os.environ.setdefault(f"MESHCORE_{key.upper()}", settings[key])
    if settings.get("hardware_preset") == "hg-aiov2":
        os.environ.setdefault("MESHCORE_EN_PINS", "16")

    loader = importlib.machinery.SourceFileLoader("termtastic_spi_bridge", str(args.bridge.resolve()))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    bridge = importlib.util.module_from_spec(spec)
    sys.modules[loader.name] = bridge
    loader.exec_module(bridge)
    install_channel_clear_handler(bridge)
    install_radio_observation_handler(bridge)

    os.umask(0o077)
    root = (state / "termtastic-mc/bridge").resolve()
    profile = hashlib.sha256(json.dumps(sorted(requested)).encode()).hexdigest()[:16] if requested else "default"
    data = root / profile
    data.mkdir(mode=0o700, parents=True, exist_ok=True)
    with (root / "radio.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            parser.error("A Termtastic MC bridge is already running")
        channel_file = data / "channels.json"
        if not channel_file.exists():
            if requested - found:
                parser.error("Some requested channels are missing from the MeshCore uConsole database")
            if not channels:
                parser.error("No unscoped channels found. Configure one in MeshCore uConsole first.")
            with tempfile.NamedTemporaryFile(mode="w", dir=data, delete=False) as output:
                json.dump(channels, output)
            Path(output.name).replace(channel_file)
        bridge.APP_NAME = str(data)
        if args.managed:
            def stop_when_client_exits():
                sys.stdin.buffer.read()
                os.kill(os.getpid(), signal.SIGINT)

            threading.Thread(target=stop_when_client_exits, daemon=True).start()
        try:
            return bridge.run_bridge("127.0.0.1", args.port, settings.get("node_name") or "uConsole")
        except KeyboardInterrupt:
            return 0


if __name__ == "__main__":
    sys.exit(main())
