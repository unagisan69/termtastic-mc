# Termtastic MC

A keyboard-driven MeshCore client using [the original Termtastic interface](https://github.com/acelot/termtastic) and a MeshCore companion backend. The upstream Chat, Nodes, Dashboard, Settings, Connection, Packets, and Logs screens are available. Messages, unread state, contacts, and path history are stored locally in SQLite.

## Screenshots

These screens use fictional channels and messages.

![Termtastic MC chat showing a conversation in the field-notes hashtag channel](docs/screenshots/chat.png)

## Build and run

```sh
cargo build --locked --release
./target/release/termtastic-mc --tcp HOST:PORT
```

Run without arguments for `127.0.0.1:5000`. Use `--probe [HOST:PORT]` to check that the companion responds without sending a radio message. Use Tab and Shift+Tab to switch screens, the arrow keys and Enter to open a chat, and Ctrl+C to quit. Inside a chat, Shift+Enter inserts a newline and F5 opens the emoji picker. **Accepted by radio** means the companion accepted the message. **Repeat heard** means the radio observed a matching rebroadcast of a channel message. **Recipient acknowledged** means a direct message received a matching MeshCore receipt.

The Connection screen can save companion endpoints and discover USB serial ports, MeshCore Bluetooth peripherals, and TCP services advertising `_meshcore._tcp`. Pair Bluetooth devices through your desktop first if they require a PIN. Replies and reactions are linked in the local UI and sent as plain quoted text so other MeshCore clients can read them.

## Mesh participation

- In the terminal, open **Settings → App → General** to enable **Advert on radio connect** or **Hourly zero-hop advert**. Both start off. In the browser, the same options are under **Settings → Automatic adverts**. The startup option waits for a radio connection and uses a 15-minute cooldown across reconnects while the app is running. The hourly option runs every 55–65 minutes while connected.
- Use **Settings → MeshCore → Identity** in the terminal or **Settings → Identity** in the browser to send a zero-hop or flood advert manually. A zero-hop advert reaches nearby nodes directly. A flood advert can propagate through repeaters. Adverts use the companion’s current location policy.
- If a DM times out, select it and press **F7** in the terminal, or choose **Reset path and retry** on its browser message. This clears the companion’s saved path and sends one retry while the original send is still tracked. A missing acknowledgement leaves delivery uncertain, so the retry can produce a duplicate.
- The **Nodes** screens show active LoRa parameters and let you filter to repeaters. Use `$repeater` in the terminal and **Repeaters** in the browser. Last heard, RSSI, and SNR appear where the radio reports them. The AIO bridge can match received repeats even when the companion filters duplicate channel messages.

## Manage channels

While connected, open **Settings → MeshCore → Channels**. The list shows joined channels by name.

- Press **A** to join a hashtag channel. Enter its name, with or without the leading **#**, and press **Enter**. Enter **Public** to join the default public channel. The app derives the key and picks a free slot.
- Press **K** to join a channel that uses a shared key. Enter the name, then paste the 32-digit hex or Base64 key.
- Select a channel and press **Delete** or **L**, then confirm with **Enter** to leave it. Your local chat history stays on the device.

![The channel manager listing joined channels by name](docs/screenshots/channels.png)

![Joining a hashtag channel by entering its name](docs/screenshots/join-hashtag.png)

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

Add `--channel '#testing'` to load just that channel. The app starts the Python bridge as a child process, waits for the local TCP listener, and releases the radio when you quit. The bridge uses the existing uConsole identity and radio settings and imports unscoped channels into a private local state directory on first launch. Channel edits persist in the selected bridge profile. A launch with `--channel` uses its own profile. The bridge reads LoRa settings from the existing MeshCore uConsole configuration at startup. The launcher defaults to the MeshCore uConsole Python environment at `/opt/venvs/meshcore-uconsole/bin/python`. Set `TERMTASTIC_MC_BRIDGE_PYTHON` if your installation uses a different interpreter. For an already running companion, use `--tcp HOST:PORT`.

## Add a uConsole panel launcher

After installing the AIO bridge files above, install the terminal client and pin its custom icon:

```sh
install -m 755 ./target/release/termtastic-mc "$HOME/.local/bin/"
python3 contrib/install-panel-launcher.py
```

The launcher uses LXTerminal and opens the onboard radio with `--aio`. On Raspberry Pi OS it adds Termtastic MC to wf-panel-pi, next to MeshCore Console when present. Use `--menu-only` to install an application menu entry on another panel, or `--binary /path/to/termtastic-mc` to select a different build. On Labwc the installer opens Termtastic MC maximized so the desktop panel stays visible. Re-run the installer to replace the previous fullscreen rule. Run `labwc --reconfigure` from the desktop session to apply the rule immediately. If the panel has cached its launchers, the change appears on your next desktop login.

## Browser interface

Open [http://127.0.0.1:8080](http://127.0.0.1:8080) on the uConsole while Termtastic MC is running from the panel. For a manual launch, add `--web 8080` to `--aio` or `--tcp HOST:PORT`. Set the panel port with `--web-port PORT` or disable it with `--web-port 0` when running the installer.

The browser uses the [MeshCore Zero frontend](https://github.com/unagisan69/meshcore-zero/tree/750f48c/meshcore_zero/web_static) with the same radio connection, messages, and channel list as the terminal. It includes chat, emoji, quoted replies, direct messages with known contacts, channel management, node search, signal charts, an offline node map, and companion identity and LoRa settings. Choose **Add Channel → Hashtag** and enter just the name to join a hashtag channel.

![Termtastic MC browser chat with a fictional field-notes conversation](docs/screenshots/browser-chat.png)

To enable access from other devices on a trusted local network, reinstall the launcher and reopen Termtastic MC.

```sh
python3 contrib/install-panel-launcher.py --web-lan
```

Open [http://clockworkpi.local:8080](http://clockworkpi.local:8080) from another device on the network. If local hostname discovery is unavailable, use the uConsole’s private IPv4 address with the same port. The installer uses your device’s hostname with a `.local` suffix. To enable this from a terminal, run `termtastic-mc --aio --web 8080 --web-lan clockworkpi.local`.

LAN mode uses plain HTTP without pairing. Anyone on the network who can reach the page can read chat history, send messages, and operate the exposed radio controls. Use it on a trusted network and keep the port off internet-facing router forwards. Running the installer without `--web-lan` restores access from the uConsole only.

## Porting backlog

See [TODO.md](TODO.md) for the remaining protocol and hardware gaps. The original Meshtastic implementation remains available in Git history.

GPL-3.0. See [LICENSE](LICENSE). Original Termtastic by acelot and its contributors. The MeshCore Zero assets retain their [MIT notice](src/web/LICENSE.meshcore-zero).
