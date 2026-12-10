# Termtastic porting checklist

Baseline: [upstream Termtastic at 8b86d22](https://github.com/acelot/termtastic/tree/8b86d22). The fork reuses its seven screens, widgets, and SQLite persistence. Features tied to Meshtastic firmware are tracked separately from the shared interface.

## Ported

- [x] Upstream chat list, multiline composer, MCOimg V3 rendering, emoji picker, message details, local history, and unread tracking.
- [x] Channel and direct chat, local companion queue status, and MeshCore direct-message receipt matching.
- [x] Node list with filters and sorting, detail popups, advertised positions, contact removal, and local favorite, ignore, and mute state.
- [x] MeshCore path discovery using the upstream trace display. Hops display MeshCore path hashes.
- [x] Dashboard and layout editor, logs, packet inspector, and database and receive indicators.
- [x] Companion identity, advertised coordinates, LoRa parameters, channel slot editing, and battery voltage.
- [x] Connection manager, saved endpoints, and TCP, USB serial, and BLE transport implementations.

## Partial or pending

- [ ] Verify USB serial and paired BLE against physical companion devices. The uConsole AIO uses TCP.
- [ ] Verify path discovery against a reachable remote MeshCore contact. MeshCore path discovery returns path hashes without per-hop SNR.
- [ ] Verify remote telemetry against a physical MeshCore sensor and decode additional Cayenne LPP sensor types. Temperature, humidity, light, pressure, voltage, and current are implemented.
- [ ] Add rich reply and reaction interoperability where the protocol supports it. Other MeshCore clients currently receive a plain quoted message.
- [ ] Add channel import, full slot browsing and editing, companion power controls, and native equivalents for device-specific settings.
- [ ] Populate dashboard modules from MeshCore capabilities. Upstream Meshtastic-specific hardware, role, uptime, and telemetry fields may be unavailable.
- [ ] Evaluate MeshCore equivalents for Meshtastic modules such as canned messages, store-and-forward, MQTT, notifications, and security administration.

Configuration-link import and setting device time from the host were also unfinished in the upstream baseline.
