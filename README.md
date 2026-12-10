# Termtastic MC

A keyboard-driven Rust terminal client for MeshCore, forked from [acelot/termtastic](https://github.com/acelot/termtastic). This first MeshCore build supports channel chat and direct messages through the MeshCore TCP companion protocol. It runs in a terminal on the uConsole. Chat history lasts for the session.

## Build and run

```sh
cargo build --locked --release
./target/release/termtastic-mc --tcp HOST:PORT
```

Run without arguments for `127.0.0.1:5000`. Use `--probe [HOST:PORT]` to check that the companion responds without sending a radio message. Use the arrow keys to select a chat, Enter to send, Page Up and Page Down to scroll, and Escape to quit. “Accepted by companion” confirms local submission.

## uConsole with HackerGadgets AIO V2

The onboard SX1262 runs over SPI. A local MeshCore bridge owns the radio and exposes it to Termtastic MC over TCP. Start with a working [MeshCore uConsole](https://github.com/cwill747/meshcore-uconsole) installation and configure your radio preset and channels there. Close other apps or services using the radio before launching the bridge. The AIO V2 LoRa power-enable line is GPIO16. For board setup, see the [HackerGadgets guide](https://hackergadgets.com/pages/hackergadgets-uconsole-rtl-sdr-lora-gps-rtc-usb-hub-all-in-one-extension-board-setup-guide).

Download the pinned [MeshTerm SPI bridge](https://github.com/jpmartineau/MeshTerm/blob/9f0571628aff354ec701a79b8f3419d361d4cd90/scripts/uconsole/meshterm-spi-bridge), then launch it using the Python interpreter from your MeshCore uConsole installation:

```sh
curl -fL -o meshterm-spi-bridge \
  https://raw.githubusercontent.com/jpmartineau/MeshTerm/9f0571628aff354ec701a79b8f3419d361d4cd90/scripts/uconsole/meshterm-spi-bridge
/opt/venvs/meshcore-uconsole/bin/python contrib/uconsole_bridge.py ./meshterm-spi-bridge
```

Leave the bridge open and run `./target/release/termtastic-mc` in a second terminal. The launcher reads the existing uConsole identity and radio settings, copies unscoped channels into a private local state directory, and binds to loopback. Pass `--channel '#testing'` to import only that channel. Use Ctrl+C in the bridge terminal when you want to give the radio back to another application. An existing MeshCore TCP companion can be used directly with `--tcp`.

## Scope and license

The initial MeshCore build covers TCP connections and text chat. Serial and BLE, persistent chat history, telemetry, and the upstream dashboard and settings UI need further porting. The Meshtastic implementation remains available in the upstream Git history.

GPL-3.0. See [LICENSE](LICENSE). Original Termtastic by acelot and its contributors.
