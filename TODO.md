# Termtastic porting checklist

Baseline: [upstream Termtastic at 8b86d22](https://github.com/acelot/termtastic/tree/8b86d22). Some upstream features depend on Meshtastic-specific firmware data. Their MeshCore equivalents should use the metadata and commands provided by the companion.

## Connections

- [ ] USB serial and Bluetooth LE companion transports.
- [ ] Interactive connection manager, discovery for TCP/BLE/serial, and saved connection profiles.
- [ ] Persist and edit connection preferences from the TUI.

## Messaging

- [ ] Persistent local chat history and unread state.
- [ ] Multiline editor, emoji picker, reactions, and message replies where the protocol supports them.
- [ ] Embedded MCOimg V3 image rendering.
- [ ] Message details and acknowledgment status beyond local companion acceptance.

## Network and device

- [ ] Dedicated contact/node browser with sorting, filtering, and a detailed info panel.
- [ ] Position display, telemetry, traceroute/path tools, and packet inspection.
- [ ] Radio and channel settings screens and MeshCore equivalents for upstream module settings and device actions.
- [ ] Dashboard widgets and layout editor, logs screen, and battery, receive, node, and other status indicators.

Upstream also lists configuration-link import and setting device time from the host as unfinished there.
