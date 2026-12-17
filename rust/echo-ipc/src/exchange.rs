//! Preallocated links between a single native owner and its control task.
//! Diagnostics are lossy. Literal text never shares an audio queue and can
//! never survive a revoked grant or an endpoint replacement.
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub sender: String,
    pub body: String,
    pub represented: u32,
    pub expires: u64,
}

pub struct Text {
    sender: [u8; 64],
    body: [u8; 4096],
    lengths: (usize, usize),
    pub represented: u32,
    expires: u64,
}

impl Text {
    pub fn copy(sender: &[u8], body: &[u8], expires: u64) -> Option<Self> {
        fn valid(bytes: &[u8], maximum: usize) -> bool {
            (1..=maximum).contains(&bytes.len())
                && str::from_utf8(bytes).is_ok_and(|s| !s.chars().any(char::is_control))
        }
        if !valid(sender, 64) || !valid(body, 4096) {
            return None;
        }
        let mut result = Self {
            sender: [0; 64],
            body: [0; 4096],
            lengths: (sender.len(), body.len()),
            represented: 0,
            expires,
        };
        result.sender[..sender.len()].copy_from_slice(sender);
        result.body[..body.len()].copy_from_slice(body);
        Some(result)
    }
    pub fn sender(&self) -> &[u8] {
        &self.sender[..self.lengths.0]
    }
    pub fn body(&self) -> &[u8] {
        &self.body[..self.lengths.1]
    }
}

const CAPACITY: usize = 8;
pub const TTL: u64 = 2_000_000_000;

pub struct Lane {
    send: Producer<Text>,
    receive: Consumer<Text>,
}

impl Lane {
    pub fn queue(&mut self, text: Text) -> bool {
        self.send.push(text).is_ok()
    }
    pub fn next_current(&mut self, now: u64) -> Option<Text> {
        for _ in 0..CAPACITY {
            let text = self.receive.pop().ok()?;
            if now < text.expires {
                return Some(text);
            }
        }
        None
    }
    /// Only the control owner allocates or reads a wire record.
    pub fn outgoing(&mut self, now: u64) -> Option<Message> {
        self.next_current(now).map(|text| Message {
            sender: str::from_utf8(text.sender()).unwrap().to_owned(),
            body: str::from_utf8(text.body()).unwrap().to_owned(),
            represented: text.represented,
            expires: text.expires,
        })
    }
    /// Refuse malformed records, discard stale or excess chat, keep PCM live.
    pub fn incoming(&mut self, message: Message, now: u64, expires: u64) -> std::io::Result<()> {
        if message.expires > expires.min(now.saturating_add(TTL)) {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let mut text = Text::copy(
            message.sender.as_bytes(),
            message.body.as_bytes(),
            message.expires,
        )
        .ok_or(std::io::ErrorKind::InvalidData)?;
        text.represented = message.represented;
        if now < message.expires {
            self.queue(text);
        }
        Ok(())
    }
}

pub struct Writer<T> {
    pub text: Lane,
    snapshots: Producer<T>,
}
impl<T> Writer<T> {
    pub fn publish(&mut self, value: T) {
        let _ = self.snapshots.push(value);
    }
}
pub struct Reader<T> {
    pub text: Lane,
    snapshots: Consumer<T>,
    latest: Option<T>,
}
impl<T: Copy> Reader<T> {
    pub fn latest(&mut self) -> Option<T> {
        for _ in 0..CAPACITY {
            let Ok(item) = self.snapshots.pop() else {
                break;
            };
            self.latest = Some(item);
        }
        self.latest
    }
}

pub fn pair<T>() -> (Writer<T>, Reader<T>) {
    let (a, b) = RingBuffer::new(CAPACITY);
    let (c, d) = RingBuffer::new(CAPACITY);
    let (write, read) = RingBuffer::new(CAPACITY);
    (
        Writer {
            text: Lane {
                send: a,
                receive: d,
            },
            snapshots: write,
        },
        Reader {
            text: Lane {
                send: c,
                receive: b,
            },
            snapshots: read,
            latest: None,
        },
    )
}

#[cfg(test)]
mod tests;
