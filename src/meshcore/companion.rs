use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose};
use sha2::{Digest, Sha256};

use super::transport::Transport;
use std::{
    collections::VecDeque,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_FRAME: usize = 512;
pub const MAX_TEXT: usize = 140;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    Channel(u8),
    Contact([u8; 6]),
}

pub struct Channel {
    pub slot: u8,
    pub name: String,
    pub id: u32,
}

pub struct Contact {
    pub key: [u8; 32],
    pub kind: u8,
    pub name: String,
    pub path: u8,
    pub last_seen: u32,
    pub latitude: i32,
    pub longitude: i32,
}

pub struct SendReceipt {
    pub timestamp: u32,
    pub token: Option<[u8; 4]>,
    pub flood: Option<bool>,
    pub ack_timeout: Duration,
}

pub struct Message {
    pub destination: Destination,
    pub text: String,
    pub timestamp: u32,
    pub hops: u8,
    pub snr: f32,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct RadioParameters {
    pub frequency_mhz: f32,
    pub bandwidth_khz: f32,
    pub spreading_factor: u32,
    pub coding_rate: u32,
}

#[derive(Clone, Debug)]
pub enum ChannelChange {
    Add(ChannelJoin),
    Leave(u32),
}

#[derive(Clone)]
pub struct ChannelJoin {
    pub name: String,
    key: [u8; 16],
}

impl std::fmt::Debug for ChannelJoin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChannelJoin")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl ChannelJoin {
    pub fn validate_name(name: &str) -> Result<()> {
        ensure!(
            (1..=31).contains(&name.len()) && !name.chars().any(char::is_control),
            "Enter a channel name of 1–31 UTF-8 bytes"
        );
        Ok(())
    }

    pub fn public_or_hashtag(name: &str) -> Result<Self> {
        let name = name.trim();
        ensure!(!name.is_empty() && name != "#", "Enter a hashtag channel name");
        let name = if name.eq_ignore_ascii_case("Public") {
            "Public".to_owned()
        } else if name.starts_with('#') {
            name.to_owned()
        } else {
            format!("#{name}")
        };
        Self::from_input(name, "")
    }

    pub fn from_input(name: String, input: &str) -> Result<Self> {
        Self::validate_name(&name)?;
        let input = input.trim();
        let key = if input.is_empty() && name.eq_ignore_ascii_case("Public") {
            // The interoperable MeshCore default Public channel key.
            [
                0x8b, 0x33, 0x87, 0xe9, 0xc5, 0xcd, 0xea, 0x6a, 0xc9, 0xe5, 0xed, 0xba, 0xa1, 0x15, 0xcd, 0x72,
            ]
        } else if input.is_empty() && name.starts_with('#') && name.len() > 1 {
            let digest = Sha256::digest(name.as_bytes());
            digest[..16].try_into()?
        } else if input.is_empty() {
            bail!("Enter the shared channel key");
        } else {
            parse_channel_key(input)?
        };
        Ok(Self { name, key })
    }
}

fn parse_channel_key(input: &str) -> Result<[u8; 16]> {
    let hex = input
        .strip_prefix("0x")
        .or_else(|| input.strip_prefix("0X"))
        .unwrap_or(input);
    if hex.len() == 32 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        let mut key = [0; 16];
        for (index, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)?;
        }
        return Ok(key);
    }

    for engine in [
        general_purpose::STANDARD,
        general_purpose::STANDARD_NO_PAD,
        general_purpose::URL_SAFE,
        general_purpose::URL_SAFE_NO_PAD,
    ] {
        if let Ok(decoded) = engine.decode(input)
            && let Ok(key) = decoded.try_into()
        {
            return Ok(key);
        }
    }
    bail!("Use a 32-digit hex or 16-byte Base64 key")
}

pub struct Companion {
    transport: Transport,
    pub name: String,
    pub key: [u8; 32],
    pub latitude: i32,
    pub longitude: i32,
    pub radio: Option<RadioParameters>,
    max_channels: u8,
    pushes: VecDeque<Vec<u8>>,
}

impl Companion {
    pub fn connect(endpoint: &str) -> Result<Self> {
        Self::open(Transport::tcp(endpoint)?)
    }

    pub fn open(transport: Transport) -> Result<Self> {
        let mut companion = Self {
            transport,
            name: String::new(),
            key: [0; 32],
            latitude: 0,
            longitude: 0,
            max_channels: 0,
            radio: None,
            pushes: VecDeque::new(),
        };
        // Request the V3 receive layouts and discover how many channel slots are available.
        companion.write(&[0x16, 3])?;
        let device = companion.response(&[0x0d]).context("Querying MeshCore device")?;
        companion.max_channels = *device.get(3).context("Device omitted its channel count")?;

        let mut start = vec![0; 8];
        start[0] = 1;
        start.extend_from_slice(b"termtastic-mc");
        companion.write(&start)?;
        let info = companion.response(&[0x05]).context("Starting MeshCore session")?;
        companion.name = clean_text(info.get(58..).context("Truncated self info")?);
        companion.key = info[4..36].try_into()?;
        companion.latitude = i32::from_le_bytes(info[36..40].try_into()?);
        companion.longitude = i32::from_le_bytes(info[40..44].try_into()?);
        let frequency = u32::from_le_bytes(info[48..52].try_into()?);
        let bandwidth = u32::from_le_bytes(info[52..56].try_into()?);
        if frequency > 0 && bandwidth > 0 {
            companion.radio = Some(RadioParameters {
                frequency_mhz: frequency as f32 / 1000.0,
                bandwidth_khz: bandwidth as f32 / 1000.0,
                spreading_factor: u32::from(info[56]),
                coding_rate: u32::from(info[57]),
            });
        }
        Ok(companion)
    }

    pub fn channels(&mut self) -> Result<Vec<Channel>> {
        let mut channels = Vec::new();
        for index in 0..self.max_channels {
            let response = self.request(&[0x1f, index], &[0x12, 0x01])?;
            if response[0] == 0x01 {
                // Older companions return a bare error for an empty slot.
                ensure!(
                    response.get(1).is_none_or(|code| *code == 2),
                    "Companion could not read channel slot {index}"
                );
                continue;
            }
            ensure!(response.get(1) == Some(&index), "Companion returned the wrong channel");
            let name = clean_text(response.get(2..34).context("Truncated channel info")?);
            if !name.is_empty() {
                let key = response.get(34..50).context("Truncated channel key")?;
                let id = channel_id(&name, key);
                channels.push(Channel { slot: index, name, id });
            }
        }
        Ok(channels)
    }

    pub fn contacts(&mut self) -> Result<Vec<Contact>> {
        let mut contacts = Vec::new();
        self.write(&[0x04])?;
        loop {
            let frame = self.response(&[0x02, 0x03, 0x04])?;
            match frame[0] {
                0x02 => continue,
                0x04 => return Ok(contacts),
                _ => contacts.push(parse_contact(&frame)?),
            }
        }
    }

    pub fn request(&mut self, command: &[u8], expected: &[u8]) -> Result<Vec<u8>> {
        self.write(command)?;
        self.response(expected)
    }

    pub fn change_channel(&mut self, change: ChannelChange) -> Result<(String, Vec<Channel>)> {
        let channels = self.channels()?;
        let (slot, name, key, status) = match change {
            ChannelChange::Add(channel) => {
                ensure!(
                    !channels
                        .iter()
                        .any(|current| current.name.eq_ignore_ascii_case(&channel.name)
                            || (current
                                .name
                                .trim_start_matches('#')
                                .eq_ignore_ascii_case(channel.name.trim_start_matches('#'))
                                && current.id == channel_id(&current.name, &channel.key))),
                    "A channel named {} is already joined",
                    channel.name
                );
                let slot = (0..self.max_channels)
                    .find(|slot| !channels.iter().any(|channel| channel.slot == *slot))
                    .context("Your companion has no free channel slots")?;
                let status = format!("Joined {}", channel.name);
                (slot, channel.name, channel.key, status)
            }
            ChannelChange::Leave(id) => {
                let mut matches = channels.iter().filter(|channel| channel.id == id);
                let channel = matches.next().context("That channel is no longer joined")?;
                ensure!(
                    matches.next().is_none(),
                    "The companion returned ambiguous channel identities"
                );
                (channel.slot, String::new(), [0; 16], format!("Left {}", channel.name))
            }
        };
        let mut command = [0; 50];
        command[0] = 0x20;
        command[1] = slot;
        command[2..2 + name.len()].copy_from_slice(name.as_bytes());
        command[34..50].copy_from_slice(&key);
        self.request(&command, &[0x00])
            .context("The companion could not update the channel")?;
        let channels = self
            .channels()
            .context("Change accepted but the channel list could not be refreshed")?;
        let reported = channels.iter().find(|channel| channel.slot == slot);
        if name.is_empty() {
            ensure!(reported.is_none(), "The companion did not clear that channel");
        } else {
            ensure!(
                reported.is_some_and(|channel| channel.id == channel_id(&name, &key)),
                "The companion did not report the new channel with the selected key"
            );
        }
        Ok((status, channels))
    }

    pub fn set_radio(&mut self, radio: RadioParameters) -> Result<()> {
        fn milli(value: f32) -> Result<u32> {
            let value = (value * 1000.0).round();
            ensure!(
                value.is_finite() && value > 0.0 && value < u32::MAX as f32,
                "Invalid radio setting"
            );
            Ok(value as u32)
        }
        ensure!((5..=12).contains(&radio.spreading_factor), "Invalid spreading factor");
        ensure!((5..=8).contains(&radio.coding_rate), "Invalid coding rate");
        let mut command = vec![0x0b];
        command.extend(milli(radio.frequency_mhz)?.to_le_bytes());
        command.extend(milli(radio.bandwidth_khz)?.to_le_bytes());
        command.push(u8::try_from(radio.spreading_factor)?);
        command.push(u8::try_from(radio.coding_rate)?);
        self.request(&command, &[0x00])?;
        self.radio = Some(radio);
        Ok(())
    }

    pub fn take_pushes(&mut self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.pushes.drain(..)
    }

    pub fn advert(&mut self, flood: bool) -> Result<()> {
        let command = [0x07, u8::from(flood)];
        self.request(if flood { &command } else { &command[..1] }, &[0x00])?;
        Ok(())
    }

    pub fn reset_path(&mut self, key: &[u8; 32]) -> Result<()> {
        let mut command = vec![0x0d];
        command.extend_from_slice(key);
        self.request(&command, &[0x00])?;
        Ok(())
    }

    pub fn send(&mut self, destination: &Destination, text: &str) -> Result<SendReceipt> {
        ensure!(!text.trim().is_empty(), "Enter a message first");
        ensure!(text.len() <= MAX_TEXT, "Message exceeds {MAX_TEXT} UTF-8 bytes");
        ensure!(!text.contains('\0'), "Message contains a NUL byte");

        let timestamp = u32::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
        let mut command = match destination {
            Destination::Channel(index) => vec![0x03, 0, *index],
            Destination::Contact(_) => vec![0x02, 0, 0],
        };
        command.extend(timestamp.to_le_bytes());
        if let Destination::Contact(prefix) = destination {
            command.extend(prefix);
        }
        command.extend(text.as_bytes());
        let reply = self.request(&command, &[0x00, 0x06])?;
        Ok(SendReceipt {
            timestamp,
            token: reply.get(2..6).and_then(|token| token.try_into().ok()),
            flood: (reply[0] == 0x06).then(|| reply.get(1).copied().unwrap_or(0) == 1),
            ack_timeout: reply
                .get(6..10)
                .and_then(|bytes| bytes.try_into().ok())
                .map(u32::from_le_bytes)
                .map(|ms| Duration::from_millis(u64::from(ms).clamp(5_000, 90_000)))
                .unwrap_or(Duration::from_secs(30)),
        })
    }

    pub fn next_message(&mut self) -> Result<Option<Message>> {
        self.write(&[0x0a])?;
        let frame = self.response(&[0x07, 0x08, 0x0a, 0x10, 0x11])?;
        if frame[0] == 0x0a {
            return Ok(None);
        }
        Ok(Some(parse_message(&frame)?))
    }

    fn write(&mut self, payload: &[u8]) -> Result<()> {
        self.transport.write(payload)
    }

    fn response(&mut self, expected: &[u8]) -> Result<Vec<u8>> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let frame = self.transport.read(deadline)?;
            if expected.contains(&frame[0]) {
                return Ok(frame);
            }
            if frame[0] >= 0x80 {
                if self.pushes.len() == 256 {
                    self.pushes.pop_front();
                }
                self.pushes.push_back(frame);
                continue;
            }
            if frame[0] == 0x01 {
                bail!("MeshCore companion rejected the command (code {:?})", frame.get(1));
            }
        }
    }
}

fn channel_id(name: &str, key: &[u8]) -> u32 {
    let mut identity = Sha256::new();
    identity.update(name.as_bytes());
    identity.update(key);
    let digest = identity.finalize();
    u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]])
}

fn clean_text(bytes: &[u8]) -> String {
    let text = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
    String::from_utf8_lossy(text)
        .chars()
        .filter(|character| !character.is_control() || *character == '\n')
        .collect()
}

pub fn parse_contact(frame: &[u8]) -> Result<Contact> {
    ensure!(frame.len() >= 148, "Truncated MeshCore contact");
    Ok(Contact {
        key: frame[1..33].try_into()?,
        kind: frame[33],
        name: clean_text(&frame[100..132]),
        path: frame[35],
        last_seen: u32::from_le_bytes(frame[132..136].try_into()?),
        latitude: i32::from_le_bytes(frame[136..140].try_into()?),
        longitude: i32::from_le_bytes(frame[140..144].try_into()?),
    })
}

fn parse_message(frame: &[u8]) -> Result<Message> {
    let (contact, offset) = match frame.first() {
        Some(0x07) => (true, 1),
        Some(0x08) => (false, 1),
        Some(0x10) => (true, 4),
        Some(0x11) => (false, 4),
        _ => bail!("Unexpected message type"),
    };
    let data = frame.get(offset..).context("Truncated message header")?;
    let (destination, text_offset, timestamp_offset, path_offset) = if contact {
        let prefix = data.get(..6).context("Truncated sender key")?.try_into()?;
        let subtype = *data.get(7).context("Missing text subtype")?;
        (Destination::Contact(prefix), if subtype == 2 { 16 } else { 12 }, 8, 6)
    } else {
        (
            Destination::Channel(*data.first().context("Missing channel index")?),
            7,
            3,
            1,
        )
    };
    Ok(Message {
        destination,
        text: clean_text(data.get(text_offset..).context("Truncated message body")?),
        timestamp: u32::from_le_bytes(
            data.get(timestamp_offset..timestamp_offset + 4)
                .context("Missing message timestamp")?
                .try_into()?,
        ),
        hops: *data.get(path_offset).context("Missing message path")?,
        snr: if offset == 4 {
            f32::from(frame[1] as i8) / 4.0
        } else {
            0.0
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_both_shared_key_formats() {
        let hex = ChannelJoin::from_input("Shared".into(), "000102030405060708090a0b0c0d0e0f").unwrap();
        let base64 = ChannelJoin::from_input("Shared".into(), "AAECAwQFBgcICQoLDA0ODw==").unwrap();
        assert_eq!(hex.key, base64.key);
        assert!(ChannelJoin::from_input("Shared".into(), "AAECAw==").is_err());
        assert!(ChannelJoin::from_input("Shared".into(), "").is_err());
    }

    #[test]
    fn ordinary_names_work_in_the_hashtag_join_flow() {
        let bare = ChannelJoin::public_or_hashtag(" test ").unwrap();
        let tagged = ChannelJoin::public_or_hashtag("#test").unwrap();
        assert_eq!(bare.name, "#test");
        assert_eq!(bare.key, tagged.key);
        assert_eq!(ChannelJoin::public_or_hashtag("public").unwrap().name, "Public");
        assert!(ChannelJoin::public_or_hashtag("#").is_err());
    }

    #[test]
    fn derives_meshcore_hashtag_and_public_keys() {
        let hashtag = ChannelJoin::from_input("#test".into(), "").unwrap();
        assert_eq!(
            hashtag.key,
            parse_channel_key("9cd8fcf22a47333b591d96a2b848b73f").unwrap()
        );
        let public = ChannelJoin::from_input("Public".into(), "").unwrap();
        assert_eq!(
            public.key,
            parse_channel_key("8b3387e9c5cdea6ac9e5edbaa115cd72").unwrap()
        );
        assert!(ChannelJoin::from_input("#test".into(), "invalid").is_err());
    }

    #[test]
    fn decodes_v3_channel_and_legacy_direct_messages() {
        let channel = b"\x11\xff\0\0\x02\xff\0\0\0\0\0Bot: pong";
        let message = parse_message(channel).unwrap();
        assert_eq!(message.destination, Destination::Channel(2));
        assert_eq!(message.text, "Bot: pong");

        let direct = b"\x07abcdef\xff\x02\0\0\0\0SIG!hello";
        let message = parse_message(direct).unwrap();
        assert_eq!(message.destination, Destination::Contact(*b"abcdef"));
        assert_eq!(message.text, "hello");
        assert!(parse_message(&direct[..13]).is_err());
    }
}
