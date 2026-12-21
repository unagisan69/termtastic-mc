//! Compatibility boundary for the original Termtastic UI and persistence services.
//! MeshCore frames are decoded by the companion client. Protobuf types here
//! are internal view data and are never sent to the MeshCore companion.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use meshtastic::protobufs::{self as proto, from_radio::PayloadVariant, mesh_packet};
use tokio::{
    sync::{broadcast, mpsc, watch},
    task::JoinHandle,
};
use tokio_graceful_shutdown::SubsystemHandle;

use crate::{
    meshcore::{
        companion::{Companion, Contact, Destination, parse_contact},
        transport::Transport,
    },
    state::{State, StateAction},
    types::{DeliveryState, MeshPacketLogRecord, Message, TracerouteItem},
};

use super::types::{CommandToMeshtastic as Command, MeshtasticEvent as Event, TextMessage};

const BROADCAST: u32 = u32::MAX;
const POLL_INTERVAL: Duration = Duration::from_millis(750);
const ADVERT_COOLDOWN: Duration = Duration::from_secs(15 * 60);
const FLOOD_COOLDOWN: Duration = Duration::from_secs(60);
const TRACK_SEND_FOR: Duration = Duration::from_secs(300);
type AdvertHistory = Arc<Mutex<HashMap<u32, Instant>>>;

struct PendingDirect {
    packet_id: u32,
    recipient: u32,
    wire_text: String,
    sent: Instant,
    timeout: Duration,
    unconfirmed: bool,
    may_retry: bool,
    flood: Option<bool>,
}

struct PendingChannel {
    packet_id: u32,
    slot: u8,
    timestamp: u32,
    text: String,
    sent: Instant,
}

pub struct MeshCoreService {
    commands: mpsc::UnboundedReceiver<Command>,
    state: watch::Receiver<State>,
    events: broadcast::Sender<Event>,
    actions: mpsc::UnboundedSender<StateAction>,
}

impl MeshCoreService {
    pub fn new(
        actions: mpsc::UnboundedSender<StateAction>,
        state: watch::Receiver<State>,
    ) -> (Self, mpsc::UnboundedSender<Command>, broadcast::Receiver<Event>) {
        let (command_tx, commands) = mpsc::unbounded_channel();
        let (events, event_rx) = broadcast::channel(2048);
        (
            Self {
                commands,
                state,
                events,
                actions,
            },
            command_tx,
            event_rx,
        )
    }

    pub async fn run(mut self, subsys: &mut SubsystemHandle) -> Result<()> {
        let advert_history = Arc::new(Mutex::new(HashMap::new()));
        let mut worker: Option<(std::sync::mpsc::Sender<Command>, JoinHandle<()>)> = None;
        loop {
            let command = tokio::select! {
                command = self.commands.recv() => command,
                _ = subsys.on_shutdown_requested() => None,
            };
            match command {
                Some(
                    command @ (Command::ConnectViaTcp(..) | Command::ConnectViaBle(..) | Command::ConnectViaSerial(..)),
                ) => {
                    stop_worker(worker.take()).await;
                    let (sender, commands) = std::sync::mpsc::channel();
                    let events = self.events.clone();
                    let actions = self.actions.clone();
                    let state = self.state.clone();
                    let advert_history = Arc::clone(&advert_history);
                    let handle = tokio::task::spawn_blocking(move || {
                        let result = connect(command).and_then(|companion| {
                            run_session(companion, commands, &events, actions, state, advert_history)
                        });
                        if let Err(error) = result {
                            let _ = events.send(Event::ConnectionError(format!("{error:#}")));
                        }
                    });
                    worker = Some((sender, handle));
                }
                Some(Command::Disconnect) => {
                    stop_worker(worker.take()).await;
                    let _ = self.events.send(Event::Disconnected);
                }
                Some(command) => {
                    if let Some((sender, _)) = &worker {
                        let _ = sender.send(command);
                    }
                }
                None => {
                    stop_worker(worker.take()).await;
                    return Ok(());
                }
            }
        }
    }
}

async fn stop_worker(worker: Option<(std::sync::mpsc::Sender<Command>, JoinHandle<()>)>) {
    if let Some((sender, handle)) = worker {
        drop(sender);
        let _ = handle.await;
    }
}

fn connect(command: Command) -> Result<Companion> {
    let transport = match command {
        Command::ConnectViaTcp(address) => {
            let address = if address.has_port() {
                address
            } else {
                address.with_port(5000)
            };
            Transport::tcp(&address.to_string())?
        }
        Command::ConnectViaSerial(path) => Transport::serial(&path)?,
        Command::ConnectViaBle(address, name) => Transport::ble(address, name.as_deref())?,
        _ => unreachable!(),
    };
    Companion::open(transport)
}

fn run_session(
    mut companion: Companion,
    commands: std::sync::mpsc::Receiver<Command>,
    events: &broadcast::Sender<Event>,
    actions: mpsc::UnboundedSender<StateAction>,
    state: watch::Receiver<State>,
    advert_history: AdvertHistory,
) -> Result<()> {
    let contacts = companion.contacts()?;
    let channels = companion.channels()?;
    let own_id = node_id(&prefix(&companion.key));
    radio_event(
        events,
        PayloadVariant::MyInfo(proto::MyNodeInfo {
            my_node_num: own_id,
            nodedb_count: u32::try_from(contacts.len() + 1)?,
            ..Default::default()
        }),
    );

    // The upstream store loads the node's history before accepting live packets.
    loop {
        match commands.recv() {
            Ok(Command::ResumeRadio) => break,
            Ok(_) => continue,
            Err(_) => return Ok(()),
        }
    }

    let mut session = Session {
        companion,
        events,
        actions,
        contacts: HashMap::new(),
        acknowledgments: HashMap::new(),
        pending_channels: Vec::new(),
        advert_signals: HashMap::new(),
        advert_history,
        last_flood: None,
        traces: HashMap::new(),
        channels: HashMap::new(),
        own_id,
    };
    session.emit_self();
    if let Some(radio) = session.companion.radio.clone() {
        let _ = session.actions.send(StateAction::MeshCoreRadioSet(radio));
    }
    session.poll_battery()?;
    for contact in contacts {
        session.add_contact(contact)?;
    }
    session.replace_channels(channels)?;
    radio_event(events, PayloadVariant::ConfigCompleteId(0));

    if state.borrow().app_general_config.meshcore_connect_advert {
        session.auto_advert();
    }
    let mut hourly_due = None;
    let mut poll_at = Instant::now();
    let mut battery_at = Instant::now() + Duration::from_secs(60);
    loop {
        use std::sync::mpsc::RecvTimeoutError;
        if state.borrow().app_general_config.meshcore_hourly_advert {
            let due = hourly_due.get_or_insert_with(next_hourly_advert);
            if Instant::now() >= *due {
                session.auto_advert();
                *due = next_hourly_advert();
            }
        } else {
            hourly_due = None;
        }
        match commands.recv_timeout(poll_at.saturating_duration_since(Instant::now())) {
            Ok(command) => session.handle(command),
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                let message = session.companion.next_message()?;
                if let Some(message) = message {
                    let (from, to, channel) = match message.destination {
                        Destination::Channel(index) => {
                            if session.heard_repeat(index, &message) {
                                poll_at = Instant::now();
                                continue;
                            }
                            let Some(channel) = session.channels.get(&index).copied() else {
                                tracing::warn!(index, "Ignoring message from unknown MeshCore channel slot");
                                continue;
                            };
                            (0, BROADCAST, channel)
                        }
                        Destination::Contact(key) => (node_id(&key), own_id, 0),
                    };
                    session.message(
                        from,
                        to,
                        channel,
                        message.text,
                        (message.timestamp, message.hops, message.snr),
                        None,
                        false,
                    );
                    poll_at = Instant::now();
                } else {
                    poll_at = Instant::now() + POLL_INTERVAL;
                }
                session.handle_pushes();
                if Instant::now() >= battery_at {
                    session.poll_battery()?;
                    battery_at = Instant::now() + Duration::from_secs(60);
                }
            }
        }
    }
}

struct Session<'a> {
    companion: Companion,
    events: &'a broadcast::Sender<Event>,
    actions: mpsc::UnboundedSender<StateAction>,
    contacts: HashMap<u32, [u8; 32]>,
    channels: HashMap<u8, u32>,
    acknowledgments: HashMap<[u8; 4], PendingDirect>,
    pending_channels: Vec<PendingChannel>,
    advert_signals: HashMap<u32, ([u8; 32], i8, i8, Instant)>,
    advert_history: AdvertHistory,
    last_flood: Option<Instant>,
    traces: HashMap<[u8; 6], (u32, Instant)>,
    own_id: u32,
}

impl Session<'_> {
    fn replace_channels(&mut self, channels: Vec<crate::meshcore::companion::Channel>) -> Result<()> {
        let old = std::mem::take(&mut self.channels);
        for channel in channels {
            ensure!(
                !self.channels.values().any(|id| *id == channel.id),
                "Duplicate MeshCore channel identity"
            );
            self.channels.insert(channel.slot, channel.id);
            let mut view = crate::types::Channel::disabled(channel.id);
            view.name = channel.name;
            view.role = if channel.slot == 0 {
                crate::types::ChannelRole::Primary
            } else {
                crate::types::ChannelRole::Secondary
            };
            view.is_enabled = true;
            let _ = self.actions.send(StateAction::ChannelSet {
                key: channel.id,
                channel: view,
            });
        }
        for id in old
            .values()
            .filter(|id| !self.channels.values().any(|current| *id == current))
        {
            let _ = self.actions.send(StateAction::ChannelSet {
                key: *id,
                channel: crate::types::Channel::disabled(*id),
            });
        }
        Ok(())
    }

    fn emit_self(&self) {
        radio_event(
            self.events,
            PayloadVariant::NodeInfo(node_info(
                self.companion.key,
                &self.companion.name,
                0,
                self.companion.latitude,
                self.companion.longitude,
                None,
            )),
        );
    }

    fn poll_battery(&mut self) -> Result<()> {
        let frame = self.companion.request(&[0x14], &[0x01, 0x0c])?;
        if let Some(bytes) = frame.get(1..3).filter(|_| frame[0] == 0x0c) {
            let mut own = node_info(
                self.companion.key,
                &self.companion.name,
                0,
                self.companion.latitude,
                self.companion.longitude,
                None,
            );
            let millivolts = u16::from_le_bytes(bytes.try_into()?);
            if millivolts > 0 {
                own.device_metrics = Some(proto::DeviceMetrics {
                    voltage: Some(f32::from(millivolts) / 1000.0),
                    ..Default::default()
                });
                radio_event(self.events, PayloadVariant::NodeInfo(own));
            }
        }
        Ok(())
    }

    fn rename(&mut self, name: String) -> Result<()> {
        ensure!(
            (1..=31).contains(&name.len()) && !name.chars().any(char::is_control),
            "Invalid MeshCore broadcast name"
        );
        let mut request = vec![0x08];
        request.extend(name.as_bytes());
        self.companion.request(&request, &[0x00])?;
        self.companion.name = name;
        let node = node_info(
            self.companion.key,
            &self.companion.name,
            0,
            self.companion.latitude,
            self.companion.longitude,
            None,
        );
        if let Some(user) = node.user {
            let _ = self.actions.send(StateAction::NodeOwnerSet((&user).into()));
        }
        Ok(())
    }

    fn add_contact(&mut self, contact: Contact) -> Result<()> {
        let id = node_id(&prefix(&contact.key));
        ensure!(
            id != self.own_id,
            "MeshCore contact conflicts with the local UI identity"
        );
        ensure!(
            !self.contacts.get(&id).is_some_and(|key| key != &contact.key),
            "MeshCore contact identity collision"
        );
        self.contacts.insert(id, contact.key);
        let mut node = node_info(
            contact.key,
            &contact.name,
            contact.last_seen,
            contact.latitude,
            contact.longitude,
            (contact.path != 0xff).then_some(u32::from(contact.path & 0x3f)),
        );
        if let Some(user) = &mut node.user {
            user.role = match contact.kind {
                2 => proto::config::device_config::Role::Router as i32,
                4 => proto::config::device_config::Role::Sensor as i32,
                _ => proto::config::device_config::Role::Client as i32,
            };
        }
        if let Some((key, snr, rssi, received)) = self.advert_signals.remove(&id)
            && key == contact.key
            && received.elapsed() < Duration::from_secs(5)
        {
            node.snr = f32::from(snr) / 4.0;
            radio_event(self.events, PayloadVariant::NodeInfo(node));
            let _ = self.events.send(Event::MeshCoreAdvertSignal {
                node_key: id,
                snr: f32::from(snr) / 4.0,
                rssi: i32::from(rssi),
            });
        } else {
            radio_event(self.events, PayloadVariant::NodeInfo(node));
        }
        Ok(())
    }

    fn message(
        &self,
        from: u32,
        to: u32,
        channel: u32,
        text: String,
        metrics: (u32, u8, f32),
        reply: Option<u32>,
        reaction: bool,
    ) -> u32 {
        let (seconds, hops, snr) = metrics;
        let id = rand::random_range(1..u32::MAX);
        let data = proto::Data {
            portnum: proto::PortNum::TextMessageApp as i32,
            payload: text.as_bytes().to_vec(),
            reply_id: reply.unwrap_or_default(),
            emoji: u32::from(reaction),
            ..Default::default()
        };
        let packet = proto::MeshPacket {
            id,
            from,
            to,
            channel,
            rx_time: (seconds > 0).then_some(seconds),
            rx_snr: snr,
            hop_start: if hops == 0xff { 0 } else { u32::from(hops & 0x3f) },
            transport_mechanism: mesh_packet::TransportMechanism::TransportInternal as i32,
            payload_variant: Some(mesh_packet::PayloadVariant::Decoded(data.clone())),
            ..Default::default()
        };
        let mut message = Message::from((&packet, &data, &text));
        if from == self.own_id {
            message.delivery_state = Some(DeliveryState::AcceptedByCompanion);
        } else {
            let _ = self.actions.send(StateAction::RxIndicatorTrigger);
        }
        let _ = self.actions.send(StateAction::MessageAdd(message));
        let _ = self
            .actions
            .send(StateAction::MeshPacketLogRecordAdd(Box::new(MeshPacketLogRecord::new(
                packet.into(),
            ))));
        id
    }

    fn send_text(&mut self, destination: Destination, text: TextMessage, reply: Option<u32>) -> Result<()> {
        let (text, wire_text, reaction) = match text {
            TextMessage::Text(text) => (text.clone(), text, false),
            TextMessage::Quoted { quote, text, reaction } => {
                let wire = quoted_text(&quote, &text);
                (text, wire, reaction)
            }
        };
        self.send_wire(destination, text, wire_text, reply, reaction, true)
    }

    fn send_wire(
        &mut self,
        destination: Destination,
        text: String,
        wire_text: String,
        reply: Option<u32>,
        reaction: bool,
        may_retry: bool,
    ) -> Result<()> {
        let receipt = self.companion.send(&destination, &wire_text)?;
        let (to, channel) = match destination {
            Destination::Channel(index) => (BROADCAST, self.channels[&index]),
            Destination::Contact(key) => (node_id(&key), 0),
        };
        let packet_id = self.message(
            self.own_id,
            to,
            channel,
            text,
            (receipt.timestamp, 0, 0.0),
            reply,
            reaction,
        );
        let sent = Instant::now();
        match destination {
            Destination::Channel(slot) => {
                if self.pending_channels.len() >= 128 {
                    self.pending_channels.remove(0);
                }
                self.pending_channels.push(PendingChannel {
                    packet_id,
                    slot,
                    timestamp: receipt.timestamp,
                    text: wire_text,
                    sent,
                });
            }
            Destination::Contact(_) => {
                if let Some(token) = receipt.token {
                    self.acknowledgments.insert(
                        token,
                        PendingDirect {
                            packet_id,
                            recipient: to,
                            wire_text,
                            sent,
                            timeout: receipt.ack_timeout,
                            unconfirmed: false,
                            may_retry,
                            flood: receipt.flood,
                        },
                    );
                }
                tracing::debug!(packet_id, recipient = to, flood = ?receipt.flood, "MeshCore direct send accepted");
            }
        }
        Ok(())
    }

    fn update_delivery(&self, packet_id: u32, status: DeliveryState) {
        let _ = self.actions.send(StateAction::MeshCoreDelivery { packet_id, status });
    }

    fn heard_repeat(&mut self, slot: u8, message: &crate::meshcore::companion::Message) -> bool {
        if message.hops == 0xff || message.hops & 0x3f == 0 {
            return false;
        }
        let Some(text) = message
            .text
            .strip_prefix(&self.companion.name)
            .and_then(|tail| tail.strip_prefix(": "))
        else {
            return false;
        };
        let Some(index) = self.pending_channels.iter().position(|pending| {
            pending.slot == slot
                && pending.timestamp == message.timestamp
                && pending.sent.elapsed() < TRACK_SEND_FOR
                && pending.text == text
        }) else {
            return false;
        };
        // Keep the matching entry to suppress further copies of the same echo.
        self.update_delivery(
            self.pending_channels[index].packet_id,
            DeliveryState::MeshCoreRepeatHeard,
        );
        true
    }

    fn retry_direct(&mut self, packet_id: u32) -> Result<()> {
        let (token, pending) = self
            .acknowledgments
            .iter()
            .find(|(_, pending)| pending.packet_id == packet_id)
            .context("This message has no retryable route in the current radio session")?;
        ensure!(
            pending.unconfirmed && pending.may_retry && pending.sent.elapsed() < TRACK_SEND_FOR,
            "You can reset the route once after the original acknowledgement times out"
        );
        let key = *self
            .contacts
            .get(&pending.recipient)
            .context("Contact is unavailable")?;
        let wire_text = pending.wire_text.clone();
        let token = *token;
        self.companion.reset_path(&key)?;
        self.send_wire(
            Destination::Contact(prefix(&key)),
            wire_text.clone(),
            wire_text,
            None,
            false,
            false,
        )?;
        if self
            .acknowledgments
            .get(&token)
            .is_some_and(|pending| pending.packet_id == packet_id)
        {
            self.acknowledgments.remove(&token);
        }
        self.update_delivery(packet_id, DeliveryState::MeshCoreRetried);
        Ok(())
    }

    fn auto_advert(&mut self) {
        let Ok(mut history) = self.advert_history.lock() else {
            return;
        };
        history.retain(|_, time| time.elapsed() < ADVERT_COOLDOWN);
        if history.contains_key(&self.own_id) {
            return;
        }
        history.insert(self.own_id, Instant::now());
        drop(history);
        if let Err(error) = self.companion.advert(false) {
            tracing::warn!(%error, "Automatic zero-hop advert rejected");
        }
    }

    fn manual_advert(&mut self, flood: bool) -> Result<()> {
        if flood {
            ensure!(
                self.last_flood.is_none_or(|last| last.elapsed() >= FLOOD_COOLDOWN),
                "Wait one minute between flood adverts"
            );
        }
        self.companion.advert(flood)?;
        if flood {
            self.last_flood = Some(Instant::now());
        }
        if let Ok(mut history) = self.advert_history.lock() {
            history.insert(self.own_id, Instant::now());
        }
        Ok(())
    }

    fn set_position(&mut self, position: Option<proto::Position>) -> Result<()> {
        let (latitude, longitude) = position.map_or((0, 0), |p| {
            (
                (f64::from(p.latitude_i()) / 10.0).round() as i32,
                (f64::from(p.longitude_i()) / 10.0).round() as i32,
            )
        });
        let mut request = vec![0x0e];
        request.extend(latitude.to_le_bytes());
        request.extend(longitude.to_le_bytes());
        request.extend([0; 4]);
        self.companion.request(&request, &[0])?;
        self.companion.latitude = latitude;
        self.companion.longitude = longitude;
        // An absent MeshCore position is represented as (0, 0) on the wire.
        let _ = self
            .actions
            .send(StateAction::NodeLastPositionSet(crate::types::NodePosition {
                node_key: self.own_id,
                datetime: jiff::Timestamp::now(),
                position: proto::Position {
                    latitude_i: (latitude != 0 || longitude != 0).then_some(latitude * 10),
                    longitude_i: (latitude != 0 || longitude != 0).then_some(longitude * 10),
                    ..Default::default()
                },
            }));
        Ok(())
    }

    fn telemetry(&mut self, node: u32) -> Result<()> {
        let key = self
            .contacts
            .get(&node)
            .context("No MeshCore contact for this request")?;
        let mut request = vec![0x27, 0, 0, 0];
        request.extend(key);
        self.companion.request(&request, &[0x00, 0x06])?;
        Ok(())
    }

    fn receive_telemetry(&self, frame: &[u8]) -> Result<()> {
        let key: [u8; 6] = frame.get(2..8).context("Missing telemetry contact")?.try_into()?;
        let node = node_id(&key);
        if !self.contacts.contains_key(&node) {
            return Ok(());
        }
        let metrics = decode_lpp(&frame[8..]);
        if metrics != proto::EnvironmentMetrics::default() {
            let _ = self.actions.send(StateAction::NodeLastTelemetrySet(Box::new(
                crate::types::NodeTelemetry {
                    node_key: node,
                    datetime: jiff::Timestamp::now(),
                    variant: proto::telemetry::Variant::EnvironmentMetrics(metrics),
                },
            )));
            let _ = self.actions.send(StateAction::Toast(crate::types::Toast::success(
                "MeshCore telemetry received",
            )));
        }
        Ok(())
    }

    fn trace(&mut self, node: u32) -> Result<()> {
        let key = self.contacts.get(&node).context("No MeshCore contact for this route")?;
        let prefix = prefix(key);
        ensure!(
            !self.traces.contains_key(&prefix),
            "A path request is already in progress"
        );
        let mut request = vec![0x34, 0];
        request.extend(key);
        self.companion.request(&request, &[0x00, 0x06])?;
        let id = rand::random_range(1..u32::MAX);
        self.traces.insert(prefix, (id, Instant::now()));
        let _ = self.actions.send(StateAction::TracerouteStart {
            node_key: node,
            message_id: id,
            datetime: jiff::Timestamp::now(),
        });
        Ok(())
    }

    fn finish_trace(&mut self, frame: &[u8]) -> Result<()> {
        let key: [u8; 6] = frame.get(2..8).context("Missing path discovery contact")?.try_into()?;
        let mut path = &frame[8..];
        let towards = read_path(&mut path)?;
        let back = read_path(&mut path)?;
        if let Some((message_id, _)) = self.traces.remove(&key) {
            let _ = self.actions.send(StateAction::TracerouteFinish {
                message_id,
                datetime: jiff::Timestamp::now(),
                route_towards: towards,
                route_back: back,
            });
        }
        Ok(())
    }

    fn handle_pushes(&mut self) {
        let pushes: Vec<_> = self.companion.take_pushes().collect();
        self.acknowledgments
            .retain(|_, pending| pending.sent.elapsed() < TRACK_SEND_FOR);
        self.pending_channels
            .retain(|pending| pending.sent.elapsed() < TRACK_SEND_FOR);
        self.advert_signals
            .retain(|_, (_, _, _, time)| time.elapsed() < Duration::from_secs(5));
        self.traces
            .retain(|_, (_, sent)| sent.elapsed() < Duration::from_secs(30));
        for frame in pushes {
            match frame[0] {
                // LOG_RX_DATA gives the on-air bytes plus signed SNR/RSSI.
                0x88 if frame.len() > 3 => {
                    let packet = proto::MeshPacket {
                        rx_time: u32::try_from(jiff::Timestamp::now().as_second()).ok(),
                        rx_snr: f32::from(frame[1] as i8) / 4.0,
                        rx_rssi: Some(i32::from(frame[2] as i8)),
                        transport_mechanism: mesh_packet::TransportMechanism::TransportInternal as i32,
                        payload_variant: Some(mesh_packet::PayloadVariant::Decoded(proto::Data {
                            portnum: proto::PortNum::UnknownApp as i32,
                            payload: frame[3..].to_vec(),
                            ..Default::default()
                        })),
                        ..Default::default()
                    };
                    let _ = self
                        .actions
                        .send(StateAction::MeshPacketLogRecordAdd(Box::new(MeshPacketLogRecord::new(
                            packet.into(),
                        ))));
                    let _ = self.actions.send(StateAction::RxIndicatorTrigger);
                }
                0xf0 if frame.get(1..4) == Some(b"TMC") => match frame.get(4..) {
                    Some([1, slot, a, b, c, d, text @ ..]) => {
                        let timestamp = u32::from_le_bytes([*a, *b, *c, *d]);
                        if let Some(pending) = self.pending_channels.iter().find(|pending| {
                            pending.slot == *slot
                                && pending.timestamp == timestamp
                                && pending.text.as_bytes() == text
                                && pending.sent.elapsed() < TRACK_SEND_FOR
                        }) {
                            self.update_delivery(pending.packet_id, DeliveryState::MeshCoreRepeatHeard);
                        }
                    }
                    Some(data) if data.len() == 35 && data[0] == 2 => {
                        let key: [u8; 32] = data[1..33].try_into().unwrap();
                        let node_key = node_id(&prefix(&key));
                        self.advert_signals
                            .insert(node_key, (key, data[33] as i8, data[34] as i8, Instant::now()));
                    }
                    _ => {}
                },
                0x8b => {
                    if let Err(error) = self.receive_telemetry(&frame) {
                        tracing::debug!(%error, "Unable to decode MeshCore telemetry");
                    }
                }
                0x8d => {
                    if let Err(error) = self.finish_trace(&frame) {
                        tracing::debug!(%error, "Unable to decode MeshCore path response");
                    }
                }
                0x8a => {
                    if let Err(error) = parse_contact(&frame).and_then(|contact| self.add_contact(contact)) {
                        tracing::debug!(%error, "Unable to update advertised MeshCore contact");
                    }
                }
                0x82 => {
                    if let Some(token) = frame.get(1..5).and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                        && let Some(pending) = self.acknowledgments.remove(&token)
                    {
                        let _ = self.actions.send(StateAction::MessageDeliveredToRecipient {
                            packet_id: pending.packet_id,
                        });
                    }
                }
                _ => {}
            }
        }
        for pending in self.acknowledgments.values_mut() {
            if !pending.unconfirmed && pending.sent.elapsed() >= pending.timeout {
                pending.unconfirmed = true;
                let _ = self.actions.send(StateAction::MeshCoreDelivery {
                    packet_id: pending.packet_id,
                    status: match (pending.may_retry, pending.flood) {
                        (false, _) => DeliveryState::MeshCoreRetryUnconfirmed,
                        (true, Some(false)) => DeliveryState::MeshCoreUnconfirmedDirect,
                        (true, Some(true)) => DeliveryState::MeshCoreUnconfirmedFlood,
                        (true, None) => DeliveryState::MeshCoreUnconfirmed,
                    },
                });
            }
        }
    }

    fn send_chat(&mut self, chat: crate::types::Chat, text: TextMessage, reply: Option<u32>) -> Result<()> {
        let destination = match chat {
            crate::types::Chat::Channel(channel_id) => self
                .channels
                .iter()
                .find_map(|(slot, id)| (*id == channel_id).then_some(Destination::Channel(*slot)))
                .context("Channel is not on the MeshCore companion")?,
            crate::types::Chat::Direct(node_id) => self
                .contacts
                .get(&node_id)
                .map(|key| Destination::Contact(prefix(key)))
                .context("Contact is not on the MeshCore companion")?,
        };
        self.send_text(destination, text, reply)
    }

    fn handle(&mut self, command: Command) {
        let event = match command {
            Command::SendBroadcastTextMessage {
                channel_id,
                reply_packet_id,
                text,
                ..
            } => match self.send_chat(crate::types::Chat::Channel(channel_id), text, reply_packet_id) {
                Ok(()) => Event::MessageAccepted,
                Err(error) => Event::MessageRejected(error.to_string()),
            },
            Command::SendDirectTextMessage {
                node_num,
                reply_packet_id,
                text,
                ..
            } => match self.send_chat(crate::types::Chat::Direct(node_num), text, reply_packet_id) {
                Ok(()) => Event::MessageAccepted,
                Err(error) => Event::MessageRejected(error.to_string()),
            },
            Command::BroadcastNodeInfo { flood } => match self.manual_advert(flood) {
                Ok(_) => Event::NodeInfoBroadcastSent,
                Err(error) => Event::NodeInfoBroadcastFailed(error.to_string()),
            },
            Command::RetryMeshCoreMessage(packet_id) => match self.retry_direct(packet_id) {
                Ok(()) => Event::MessageAccepted,
                Err(error) => Event::MessageRejected(error.to_string()),
            },
            Command::DeleteNode { node_num, .. } => {
                let Some(key) = self.contacts.get(&node_num) else {
                    let _ = self.events.send(Event::NodeRemoveFailed("No MeshCore contact".into()));
                    return;
                };
                let mut request = vec![0x0f];
                request.extend(key);
                match self.companion.request(&request, &[0x00]) {
                    Ok(_) => {
                        self.contacts.remove(&node_num);
                        let _ = self.actions.send(StateAction::NodeDelete { node_key: node_num });
                        Event::NodeRemoveAccepted
                    }
                    Err(error) => Event::NodeRemoveFailed(error.to_string()),
                }
            }
            Command::FavoriteNode { node, .. } => Event::NodeFavoriteAccepted(node.key),
            Command::UnfavoriteNode { node_num, .. } => Event::NodeUnfavoriteAccepted(node_num),
            Command::IgnoreNode { node_num, .. } => Event::NodeIgnoreAccepted(node_num),
            Command::UnignoreNode { node_num, .. } => Event::NodeUnignoreAccepted(node_num),
            Command::ToggleMutedNode { node_num, .. } => Event::NodeToggleMutedAccepted(node_num),
            Command::WebControl(control, reply) => {
                use crate::web::RadioControl;
                let result = match control {
                    RadioControl::Channel(change) => {
                        let name = match &change {
                            crate::meshcore::companion::ChannelChange::Add(channel) => Some(channel.name.clone()),
                            _ => None,
                        };
                        self.companion.change_channel(change).and_then(|(_, channels)| {
                            let id = name.and_then(|name| {
                                channels
                                    .iter()
                                    .find(|channel| channel.name == name)
                                    .map(|channel| channel.id)
                            });
                            self.replace_channels(channels)?;
                            Ok(serde_json::json!({"chat": id.map(|id| format!("channel:{id}"))}))
                        })
                    }
                    RadioControl::Send(chat, text) => self
                        .send_chat(chat, TextMessage::Text(text), None)
                        .map(|()| serde_json::json!({})),
                    RadioControl::Rename(name) => self.rename(name).map(|()| serde_json::json!({})),
                    RadioControl::Radio(radio) => self.companion.set_radio(radio.clone()).map(|()| {
                        let _ = self.actions.send(StateAction::MeshCoreRadioSet(radio));
                        serde_json::json!({})
                    }),
                    RadioControl::Announce(flood) => self.manual_advert(flood).map(|()| serde_json::json!({})),
                    RadioControl::Retry(packet_id) => self.retry_direct(packet_id).map(|()| serde_json::json!({})),
                };
                let _ = reply.try_send(result);
                return;
            }
            Command::ChangeMeshCoreChannel(change) => {
                let result = self.companion.change_channel(change).and_then(|(message, channels)| {
                    self.replace_channels(channels)?;
                    Ok(message)
                });
                let toast = match result {
                    Ok(message) => crate::types::Toast::success(message),
                    Err(error) => {
                        tracing::warn!(%error, "MeshCore channel update failed");
                        crate::types::Toast::error(format!("{error:#}"))
                    }
                };
                let _ = self.actions.send(StateAction::Toast(toast));
                return;
            }
            Command::SaveMeshCoreRadio(radio) => match self.companion.set_radio(radio.clone()) {
                Ok(()) => {
                    let _ = self.actions.send(StateAction::MeshCoreRadioSet(radio));
                    Event::ConfigSaved(crate::types::FormId::RadioLora)
                }
                Err(error) => {
                    tracing::warn!(%error, "MeshCore radio settings update failed");
                    Event::ConfigSaveFailed(crate::types::FormId::RadioLora)
                }
            },
            Command::SaveConfig { form_id, .. } | Command::SaveModuleConfig { form_id, .. } => {
                Event::ConfigSaveFailed(form_id)
            }
            Command::SaveChannelsConfig { form_id, .. } => Event::ChannelsSaveFailed(form_id),
            Command::SaveUser { form_id, user, .. } => match self.rename(user.long_name) {
                Ok(()) => Event::UserSaved(form_id),
                Err(error) => {
                    tracing::warn!(%error, "MeshCore name update failed");
                    Event::UserSaveFailed(form_id)
                }
            },
            Command::SetPosition { position, .. } => match self.set_position(position) {
                Ok(()) => Event::ConfigSaved(crate::types::FormId::DevicePosition),
                Err(error) => {
                    tracing::warn!(%error, "MeshCore position update failed");
                    Event::ConfigSaveFailed(crate::types::FormId::DevicePosition)
                }
            },
            Command::SaveCannedMessages { .. } => Event::CannedMessagesSaveFailed,
            Command::RequestTelemetry { node_num } => {
                let toast = match self.telemetry(node_num) {
                    Ok(()) => crate::types::Toast::normal("MeshCore telemetry requested"),
                    Err(error) => crate::types::Toast::error(error.to_string()),
                };
                let _ = self.actions.send(StateAction::Toast(toast));
                return;
            }
            Command::RunTraceroute { node_num, .. } => match self.trace(node_num) {
                Ok(()) => Event::TracerouteStarted,
                Err(error) => Event::TracerouteFailed(error.to_string()),
            },
            Command::Reboot { .. } => Event::RebootFailed,
            Command::Shutdown { .. } => Event::ShutdownFailed,
            _ => return,
        };
        let _ = self.events.send(event);
    }
}

fn radio_event(events: &broadcast::Sender<Event>, payload: PayloadVariant) {
    let _ = events.send(Event::IncomingRadioPacket(Box::new(payload)));
}

fn prefix(key: &[u8; 32]) -> [u8; 6] {
    key[..6].try_into().expect("fixed public key")
}

fn node_id(prefix: &[u8; 6]) -> u32 {
    // The upstream stores use u32 node IDs. Keep the mapping stable on disk
    // and check for aliases before exposing an addressable contact.
    let value = prefix.iter().fold(2166136261u32, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(16777619)
    });
    1 + value % (u32::MAX - 1)
}

fn node_info(
    key: [u8; 32],
    name: &str,
    last_heard: u32,
    latitude: i32,
    longitude: i32,
    hops_away: Option<u32>,
) -> proto::NodeInfo {
    proto::NodeInfo {
        num: node_id(&prefix(&key)),
        user: Some(proto::User {
            id: key.iter().map(|byte| format!("{byte:02x}")).collect(),
            long_name: name.into(),
            short_name: name.chars().take(4).collect(),
            public_key: key.to_vec(),
            ..Default::default()
        }),
        last_heard,
        hops_away,
        position: (latitude != 0 || longitude != 0).then(|| proto::Position {
            latitude_i: latitude.checked_mul(10),
            longitude_i: longitude.checked_mul(10),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn decode_lpp(mut data: &[u8]) -> proto::EnvironmentMetrics {
    let mut metrics = proto::EnvironmentMetrics::default();
    while let Some((&[_channel, kind], rest)) = data.split_first_chunk::<2>() {
        let width = match kind {
            0 | 1 | 102 | 104 => 1,
            2 | 3 | 101 | 103 | 115 | 116 | 117 => 2,
            113 | 134 => 6,
            136 => 9,
            _ => break,
        };
        let Some((value, tail)) = rest.split_at_checked(width) else {
            break;
        };
        let u16_value = || f32::from(u16::from_be_bytes([value[0], value[1]]));
        match kind {
            101 => metrics.lux = Some(u16_value()),
            103 => metrics.temperature = Some(f32::from(i16::from_be_bytes([value[0], value[1]])) / 10.0),
            104 => metrics.relative_humidity = Some(f32::from(value[0]) / 2.0),
            115 => metrics.barometric_pressure = Some(u16_value() / 10.0),
            116 => metrics.voltage = Some(u16_value() / 100.0),
            117 => metrics.current = Some(u16_value() / 1000.0),
            _ => {}
        }
        data = tail;
    }
    metrics
}

fn next_hourly_advert() -> Instant {
    Instant::now() + Duration::from_secs(rand::random_range(3300..=3900))
}

fn quoted_text(quote: &str, text: &str) -> String {
    let max_quote = crate::meshcore::companion::MAX_TEXT.saturating_sub(text.len() + 3);
    let end = quote.floor_char_boundary(quote.len().min(max_quote));
    if end == 0 {
        return text.to_owned();
    }
    format!("> {}\n{}", &quote[..end], text)
}

fn read_path(path: &mut &[u8]) -> Result<Vec<TracerouteItem>> {
    let (&descriptor, rest) = path.split_first().context("Missing MeshCore path descriptor")?;
    *path = rest;
    if descriptor == 0xff {
        return Ok(Vec::new());
    }
    let width = 1 + usize::from(descriptor >> 6);
    let size = width * usize::from(descriptor & 0x3f);
    let (bytes, remaining) = rest.split_at_checked(size).context("Truncated MeshCore path")?;
    *path = remaining;
    Ok(bytes
        .chunks_exact(width)
        .map(|hop| TracerouteItem::MeshCoreHash(hop.iter().map(|byte| format!("{byte:02x}")).collect()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_path_hashes_and_rejects_truncated_frames() {
        let mut bytes = &[0x42, 0, 1, 2, 0, 0xff][..];
        assert_eq!(
            read_path(&mut bytes).unwrap(),
            vec![
                TracerouteItem::MeshCoreHash("0001".into()),
                TracerouteItem::MeshCoreHash("0200".into()),
            ]
        );
        assert!(read_path(&mut bytes).unwrap().is_empty());
        assert!(bytes.is_empty());
        assert!(read_path(&mut &[0x81, 1, 2][..]).is_err());
    }
}
