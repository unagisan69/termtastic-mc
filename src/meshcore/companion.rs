use anyhow::{Context, Result, bail, ensure};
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
    pub name: String,
    pub path: u8,
    pub last_seen: u32,
    pub latitude: i32,
    pub longitude: i32,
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

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct ChannelEdit {
    pub slot: u32,
    pub name: String,
    pub secret: Vec<u8>,
}

impl std::fmt::Debug for ChannelEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChannelEdit")
            .field("slot", &self.slot)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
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
                continue;
            }
            ensure!(response.get(1) == Some(&index), "Companion returned the wrong channel");
            let name = clean_text(response.get(2..34).context("Truncated channel info")?);
            if !name.is_empty() {
                let mut identity = Sha256::new();
                identity.update(name.as_bytes());
                identity.update(response.get(34..50).context("Truncated channel key")?);
                let digest = identity.finalize();
                let id = u32::from_le_bytes(digest[..4].try_into()?);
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

    pub fn set_channel(&mut self, channel: ChannelEdit) -> Result<()> {
        ensure!(
            channel.slot < u32::from(self.max_channels),
            "Channel slot is beyond the companion limit"
        );
        ensure!(
            channel.name.len() <= 31 && !channel.name.chars().any(char::is_control),
            "Invalid channel name"
        );
        ensure!(
            channel.name.is_empty() || channel.secret.len() == 16,
            "A channel needs a 16-byte key"
        );
        let mut command = [0; 50];
        command[0] = 0x20;
        command[1] = u8::try_from(channel.slot)?;
        command[2..2 + channel.name.len()].copy_from_slice(channel.name.as_bytes());
        if !channel.name.is_empty() {
            command[34..50].copy_from_slice(&channel.secret);
        }
        self.request(&command, &[0x00])?;
        Ok(())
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

    pub fn send(&mut self, destination: &Destination, text: &str) -> Result<Option<[u8; 4]>> {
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
        Ok(reply.get(2..6).and_then(|token| token.try_into().ok()))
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
