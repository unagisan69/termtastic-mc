use std::collections::BTreeMap;

use super::*;

pub(super) fn snapshot(state: &State, selected: Option<Chat>) -> Value {
    let mut channels: Vec<_> = state.channels.values().filter(|channel| channel.is_enabled).collect();
    channels.sort_by_key(|channel| (channel.name != "Public", channel.name.to_lowercase()));
    let mut chats: Vec<_> = channels
        .into_iter()
        .map(|channel| {
            let kind = if channel.name.eq_ignore_ascii_case("Public") {
                "public"
            } else if channel.name.starts_with('#') {
                "hashtag"
            } else {
                "private"
            };
            conversation(state, Chat::Channel(channel.key), &channel.name, kind)
        })
        .collect();

    let mut direct: Vec<_> = state.chats.keys().filter(|chat| chat.is_direct()).copied().collect();
    if let Some(Chat::Direct(id)) = selected {
        let chat = Chat::Direct(id);
        if !direct.contains(&chat) && state.nodes.get(&id).is_some_and(|node| contact(state, node)) {
            direct.push(chat);
        }
    }
    chats.extend(direct.into_iter().filter_map(|chat| match chat {
        Chat::Direct(id) => Some(conversation(state, chat, &node_name(state, id), "dm")),
        _ => None,
    }));

    let history: Vec<_> = selected
        .filter(|chat| match chat {
            Chat::Direct(_) => true,
            Chat::Channel(id) => state.channels.get(id).is_some_and(|channel| channel.is_enabled),
        })
        .and_then(|chat| state.chats.get(&chat))
        .into_iter()
        .flat_map(|chat| {
            chat.ids
                .iter()
                .rev()
                .take(100)
                .rev()
                .filter_map(|id| state.messages.get(id))
                .map(|message| {
                    let status = match message.delivery_state.as_ref() {
                        Some(DeliveryState::Sending) => "sending",
                        Some(DeliveryState::AcceptedByCompanion) => "accepted",
                        Some(DeliveryState::DeliveredToRecipient | DeliveryState::DeliveredToRecipientProven) => "delivered",
                        Some(DeliveryState::MeshCoreRepeatHeard) => "repeated",
                        Some(DeliveryState::MeshCoreUnconfirmed) => "unconfirmed",
                        Some(DeliveryState::MeshCoreUnconfirmedDirect) => "unconfirmed-direct",
                        Some(DeliveryState::MeshCoreUnconfirmedFlood) => "unconfirmed-flood",
                        Some(DeliveryState::MeshCoreRetried) => "retried",
                        Some(DeliveryState::MeshCoreRetryUnconfirmed) => "retry-unconfirmed",
                        Some(DeliveryState::DeliveredToMesh) => "mesh-ack",
                        Some(DeliveryState::RoutingError(_) | DeliveryState::DeliveryProofFailed) => "failed",
                        None => "",
                    };
                    let (sender, text) = message_content(state, message);
                    json!({
                        "id": message.id, "sender": sender,
                        "text": text, "timestamp": message.datetime.as_second(),
                        "hops": (state.my_node_key != Some(message.from)).then_some(message.hops),
                        "outgoing": state.my_node_key == Some(message.from), "status": status,
                        "retryable": message.delivery_state.as_ref().is_some_and(DeliveryState::meshcore_can_retry) && selected.is_some_and(|chat| chat.is_direct())
                            && jiff::Timestamp::now().as_second().saturating_sub(message.datetime.as_second()) < 300
                    })
                })
        })
        .collect();
    let online = connected(state).is_ok();
    let radio = match &state.connection_state {
        ConnectionState::Connected if online => "Radio connected",
        ConnectionState::NotConnected | ConnectionState::ProblemDetected { .. } => "Radio disconnected",
        _ => "Connecting to radio…",
    };
    json!({
        "name": state.my_node_key.map(|key| node_name(state, key)).unwrap_or_else(|| "Termtastic MC".into()),
        "online": online, "radio": radio, "limit": MAX_TEXT, "prefix": 0, "chats": chats, "history": history,
    })
}

fn conversation(state: &State, chat: Chat, name: &str, kind: &str) -> Value {
    let preview = state
        .chats
        .get(&chat)
        .and_then(|chat| chat.ids.last())
        .and_then(|id| state.messages.get(id))
        .map(|msg| msg.text_oneline());
    json!({
        "id": chat_id(chat), "name": name, "kind": if chat.is_direct() { "dm" } else { "channel" },
        "type": kind, "unread": state.unread_messages_count_by_chat(chat), "preview": preview
    })
}

pub(super) fn nodes(state: &State) -> Value {
    let nodes: Vec<_> = state
        .nodes
        .values()
        .filter(|node| contact(state, node))
        .map(|node| {
            json!({
                "public_key": node_key(node), "name": node.long_name(),
                "adv_type": if node.is_meshcore_repeater() { 2 } else { 0 },
                "map_snr": node.rssi.map(|_| node.snr),
                "map_rssi": node.rssi, "map_heard_at": node.last_heard.map(|time| time.as_second()),
            })
        })
        .collect();
    json!({"nodes": nodes, "radio": state.meshcore_radio})
}

pub(super) fn map(state: &State) -> Value {
    let now = jiff::Timestamp::now().as_second();
    let coordinates = |position: &crate::types::NodePosition| {
        [
            f64::from(position.position.latitude_i()) / 1e7,
            f64::from(position.position.longitude_i()) / 1e7,
        ]
    };
    let nodes: Vec<_> = state
        .nodes
        .values()
        .filter(|node| contact(state, node))
        .filter_map(|node| {
            let [lat, lon] = coordinates(state.nodes_last_position.get(&node.key)?);
            let age = node.last_heard.map(|heard| (now - heard.as_second()).max(0));
            Some(json!({
                "key": node_key(node), "name": node.long_name(), "type": if node.is_meshcore_repeater() { 2 } else { 0 },
                "lat": lat, "lon": lon, "age": age, "stale": age.is_none_or(|age| age >= 86400),
                "rssi": node.rssi,
            }))
        })
        .collect();
    let centre = state
        .my_node_key
        .and_then(|key| state.nodes_last_position.get(&key))
        .map(coordinates)
        .filter(|point| *point != [0.0, 0.0]);
    json!({"centre": centre, "source": "Companion position", "total": state.nodes.values().filter(|node| contact(state, node)).count(), "nodes": nodes})
}

pub(super) fn settings(state: &State) -> Value {
    json!({
        "name": state.my_node_key.map(|key| node_name(state, key)),
        "radio": state.meshcore_radio, "online": connected(state).is_ok(),
        "advert_connect": state.app_general_config.meshcore_connect_advert,
        "advert_hourly": state.app_general_config.meshcore_hourly_advert,
    })
}

pub(super) fn signal(state: &State, spot: &(String, i64)) -> Value {
    let now = jiff::Timestamp::now().as_second();
    let mut minutes = BTreeMap::<i64, u32>::new();
    let mut snr = Vec::new();
    let mut rssi = Vec::new();
    let packets: Vec<_> = state
        .mesh_packets_log
        .iter()
        .filter_map(|record| {
            let packet = &record.mesh_packet.packet;
            let time = i64::from(packet.rx_time?);
            if time == 0 || time < now - 3600 || Some(packet.from) == state.my_node_key {
                return None;
            }
            let strength = packet.rx_rssi.filter(|rssi| *rssi != 0);
            *minutes.entry(time / 60 * 60).or_default() += 1;
            if time >= spot.1 {
                snr.push(packet.rx_snr);
                rssi.extend(strength);
            }
            let size = match &record.mesh_packet.variant {
                crate::meshtastic::types::MeshPacketVariant::Decoded { data, .. } => data.payload.len(),
                crate::meshtastic::types::MeshPacketVariant::Encrypted { data } => data.len(),
                _ => 0,
            };
            Some(json!({
                "id": record.id, "time": time, "type": "MeshCore",
                "hops": packet.hop_start.saturating_sub(packet.hop_limit), "size": size,
                "rssi": strength, "snr": packet.rx_snr,
            }))
        })
        .collect();
    snr.sort_by(f32::total_cmp);
    rssi.sort_unstable();
    let seconds = (now - spot.1.max(now - 3600)).max(0);
    json!({
        "now": now, "minutes": minutes.into_iter().map(|(minute, count)| (minute, count, 0)).collect::<Vec<_>>(),
        "packets": packets, "spots": [{
            "label": spot.0, "started": spot.1, "seconds": seconds,
            "packets": snr.len(), "errors": null, "error_rate": null,
            "per_minute": if seconds > 0 { Some(snr.len() as i64 * 60 / seconds) } else { None },
            "rssi": rssi.get(rssi.len() / 2), "snr": snr.get(snr.len() / 2), "noise": null,
        }]
    })
}
