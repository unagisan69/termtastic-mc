use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_FRAME: usize = 512;
pub const MAX_TEXT: usize = 140;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    Channel(u8),
    Contact([u8; 6]),
}

pub struct Conversation {
    pub destination: Destination,
    pub name: String,
}

pub struct Message {
    pub destination: Destination,
    pub text: String,
    pub outgoing: bool,
}

pub struct Companion {
    stream: TcpStream,
    pub name: String,
    max_channels: u8,
}

impl Companion {
    pub fn connect(endpoint: &str) -> Result<Self> {
        let addresses = endpoint.to_socket_addrs().context("Resolving companion address")?;
        let mut connection = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, TIMEOUT) {
                Ok(stream) => {
                    connection = Some(Ok(stream));
                    break;
                }
                Err(error) => connection = Some(Err(error)),
            }
        }
        let stream = connection
            .context("No addresses found")?
            .with_context(|| format!("Connecting to MeshCore companion at {endpoint}"))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.set_nodelay(true)?;

        let mut companion = Self {
            stream,
            name: String::new(),
            max_channels: 0,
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
        Ok(companion)
    }

    pub fn load_conversations(&mut self) -> Result<Vec<Conversation>> {
        let mut conversations = Vec::new();
        for index in 0..self.max_channels {
            self.write(&[0x1f, index])?;
            let response = self.response(&[0x12, 0x01])?;
            if response[0] == 0x01 {
                continue;
            }
            ensure!(response.get(1) == Some(&index), "Companion returned the wrong channel");
            let name = clean_text(response.get(2..34).context("Truncated channel info")?);
            if !name.is_empty() {
                conversations.push(Conversation {
                    destination: Destination::Channel(index),
                    name,
                });
            }
        }

        self.write(&[0x04])?;
        loop {
            let contact = self.response(&[0x02, 0x03, 0x04])?;
            match contact[0] {
                0x02 => continue,
                0x04 => break,
                _ => {}
            }
            let prefix: [u8; 6] = contact.get(1..7).context("Truncated contact key")?.try_into()?;
            let name = clean_text(contact.get(100..132).context("Truncated contact name")?);
            if !conversations
                .iter()
                .any(|entry| entry.destination == Destination::Contact(prefix))
            {
                conversations.push(Conversation {
                    destination: Destination::Contact(prefix),
                    name,
                });
            }
        }
        Ok(conversations)
    }

    pub fn send(&mut self, destination: &Destination, text: &str) -> Result<()> {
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
        self.write(&command)?;
        self.response(&[0x00, 0x06])?;
        Ok(())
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
        let length = u16::try_from(payload.len())?.to_le_bytes();
        let mut frame = Vec::with_capacity(payload.len() + 3);
        frame.extend([b'<', length[0], length[1]]);
        frame.extend(payload);
        self.stream.write_all(&frame).context("Writing to MeshCore companion")
    }

    fn response(&mut self, expected: &[u8]) -> Result<Vec<u8>> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let mut header = [0; 3];
            self.read_until(&mut header, deadline)?;
            ensure!(header[0] == b'>', "Invalid MeshCore TCP frame marker");
            let length = usize::from(u16::from_le_bytes([header[1], header[2]]));
            ensure!(
                (1..=MAX_FRAME).contains(&length),
                "Invalid MeshCore frame length {length}"
            );
            let mut frame = vec![0; length];
            self.read_until(&mut frame, deadline)?;
            if expected.contains(&frame[0]) {
                return Ok(frame);
            }
            if frame[0] == 0x01 {
                bail!("MeshCore companion rejected the command (code {:?})", frame.get(1));
            }
        }
    }

    fn read_until(&mut self, mut buffer: &mut [u8], deadline: Instant) -> Result<()> {
        while !buffer.is_empty() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "Timed out waiting for MeshCore companion");
            self.stream.set_read_timeout(Some(remaining))?;
            match self.stream.read(buffer) {
                Ok(0) => bail!("MeshCore companion disconnected"),
                Ok(count) => buffer = &mut buffer[count..],
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error).context("Reading MeshCore companion response"),
            }
        }
        Ok(())
    }
}

fn clean_text(bytes: &[u8]) -> String {
    let text = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
    String::from_utf8_lossy(text)
        .chars()
        .filter(|character| !character.is_control() || *character == '\n')
        .collect()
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
    let (destination, text_offset) = if contact {
        let prefix = data.get(..6).context("Truncated sender key")?.try_into()?;
        let subtype = *data.get(7).context("Missing text subtype")?;
        (Destination::Contact(prefix), if subtype == 2 { 16 } else { 12 })
    } else {
        (Destination::Channel(*data.first().context("Missing channel index")?), 7)
    };
    Ok(Message {
        destination,
        text: clean_text(data.get(text_offset..).context("Truncated message body")?),
        outgoing: false,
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
