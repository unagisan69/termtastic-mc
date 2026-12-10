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

Install the bridge files once, using the [pinned MeshTerm SPI bridge](https://github.com/jpmartineau/MeshTerm/blob/9f0571628aff354ec701a79b8f3419d361d4cd90/scripts/uconsole/meshterm-spi-bridge):

```sh
data="${XDG_DATA_HOME:-$HOME/.local/share}/termtastic-mc"
mkdir -p "$data" "$HOME/.local/bin"
install -m 644 contrib/uconsole_bridge.py "$data/"
install -m 755 contrib/termtastic-mc-bridge "$HOME/.local/bin/"
curl -fL -o "$data/meshterm-spi-bridge" \
  https://raw.githubusercontent.com/jpmartineau/MeshTerm/9f0571628aff354ec701a79b8f3419d361d4cd90/scripts/uconsole/meshterm-spi-bridge
```

Start the client and radio together from one terminal:

```sh
./target/release/termtastic-mc --aio
```

Add `--channel '#testing'` to load just that channel. The app starts the Python bridge as a child process, waits for the local TCP listener, and releases the radio when you quit. The bridge uses the existing uConsole identity and radio settings and copies unscoped channels into a private local state directory. The launcher defaults to the MeshCore uConsole Python environment at `/opt/venvs/meshcore-uconsole/bin/python`. Set `TERMTASTIC_MC_BRIDGE_PYTHON` if your installation uses a different interpreter. For an already running companion, use `--tcp HOST:PORT`.

## Add a uConsole panel launcher

After installing the AIO bridge files above, install the terminal client and pin its custom icon:

```sh
install -m 755 ./target/release/termtastic-mc "$HOME/.local/bin/"
python3 contrib/install-panel-launcher.py
```

The launcher uses LXTerminal and opens the onboard radio with `--aio`. On Raspberry Pi OS it adds Termtastic MC to wf-panel-pi, next to MeshCore Console when present. Use `--menu-only` to install an application menu entry on another panel, or `--binary /path/to/termtastic-mc` to select a different build. If the current panel has cached its launchers, the change appears on your next desktop login.

## Porting backlog

See [TODO.md](TODO.md) for features from upstream Termtastic that are still missing or partial. The original Meshtastic implementation remains available in Git history.

GPL-3.0. See [LICENSE](LICENSE). Original Termtastic by acelot and its contributors.
