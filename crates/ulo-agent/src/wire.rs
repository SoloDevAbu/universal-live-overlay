//! The messages between the helper and the app: one JSON document per line.

use std::io;

use data_encoding::HEXLOWER;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

/// Changes when helper and app of different versions would not understand
/// each other. An agent can go on using the helper it started while the app
/// is updated.
pub(crate) const PROTOCOL: u32 = 1;
/// Longest line the app reads. No call needs more.
pub(crate) const MAX_CALL_BYTES: usize = 64 * 1024;
/// Longest line the helper reads.
pub(crate) const MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;

/// 32 bytes, written as hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bytes32(pub [u8; 32]);

impl Serialize for Bytes32 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&HEXLOWER.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes32 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        HEXLOWER
            .decode(text.as_bytes())
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom("expected 32 bytes"))
    }
}

/// What the helper sends.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum FromHelper {
    Hello {
        protocol: u32,
        agent: i64,
        nonce: Bytes32,
    },
    Proof {
        proof: Bytes32,
    },
    Call {
        id: u64,
        tool: String,
        arguments: Value,
    },
    /// The agent no longer waits for this call.
    Cancel {
        id: u64,
    },
}

/// What the app sends.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum FromApp {
    Challenge { nonce: Bytes32, proof: Bytes32 },
    Welcome,
    Refused { reason: Refusal },
    Reply { id: u64, reply: Reply },
}

/// Why the app does not let a helper in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Refusal {
    #[error(
        "Universal Live Overlay does not accept this key. The user may have removed this agent: they can add it again on the app's AI agents screen."
    )]
    Key,
    #[error(
        "Universal Live Overlay has been updated since this helper was started. Restart the agent."
    )]
    Protocol,
    #[error("Too many agents are connected to Universal Live Overlay.")]
    Busy,
}

/// The answer to a call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Reply {
    /// It worked, and this is what came of it: an object.
    Done { done: Value },
    /// It did not, and this is why, in words for the agent.
    Failed { failed: String },
}

impl Reply {
    pub fn done(value: Value) -> Self {
        Self::Done { done: value }
    }

    pub fn failed(text: impl Into<String>) -> Self {
        Self::Failed {
            failed: text.into(),
        }
    }
}

/// Reads messages. A read that is given up half way loses nothing: the next
/// one goes on where it stopped.
#[derive(Debug)]
pub(crate) struct Receiver<R> {
    reader: R,
    line: Vec<u8>,
    max: usize,
}

impl<R: AsyncBufRead + Unpin> Receiver<R> {
    pub fn new(reader: R, max: usize) -> Self {
        Self {
            reader,
            line: Vec::new(),
            max,
        }
    }

    /// The next message, or `None` when the other side has closed the
    /// connection. A line that is too long or not a message is an error, and
    /// nothing can be read after it.
    pub async fn receive<T: DeserializeOwned>(&mut self) -> io::Result<Option<T>> {
        loop {
            let available = self.reader.fill_buf().await?;
            if available.is_empty() {
                return if self.line.is_empty() {
                    Ok(None)
                } else {
                    Err(io::ErrorKind::UnexpectedEof.into())
                };
            }
            let end = available.iter().position(|byte| *byte == b'\n');
            let taken = end.unwrap_or(available.len());
            if self.line.len() + taken > self.max {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "message too long",
                ));
            }
            self.line.extend_from_slice(&available[..taken]);
            self.reader.consume(taken + usize::from(end.is_some()));
            if end.is_some() {
                // The error would quote what was sent.
                let message = serde_json::from_slice(&self.line)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not a message"));
                self.line.clear();
                return message.map(Some);
            }
        }
    }
}

pub(crate) async fn send<W, T>(writer: &mut W, message: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    writer.write_all(&line(message)?).await?;
    writer.flush().await
}

/// Without its end, a message counts as none.
pub(crate) fn line<T: Serialize>(message: &T) -> io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    Ok(line)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn messages_arrive_whole_even_when_a_read_was_given_up() {
        let (mut near, far) = tokio::io::duplex(8);
        let mut receiver = Receiver::new(tokio::io::BufReader::new(far), 1000);
        near.write_all(b"{\"type\":").await.expect("write");
        let early = receiver.receive::<FromHelper>();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), early)
                .await
                .is_err()
        );
        let writing = tokio::spawn(async move {
            near.write_all(b"\"cancel\",\"id\":7}\n{\"type\":\"cancel\",\"id\":8}\n")
                .await
                .expect("write");
        });
        for expected in [7, 8] {
            match receiver.receive().await.expect("read") {
                Some(FromHelper::Cancel { id }) => assert_eq!(id, expected),
                other => panic!("{other:?}"),
            }
        }
        writing.await.expect("written");
        assert!(
            receiver
                .receive::<FromHelper>()
                .await
                .expect("end")
                .is_none()
        );
    }

    #[tokio::test]
    async fn what_is_too_long_or_not_a_message_ends_the_connection() {
        for (sent, max) in [
            (&b"{\"type\":\"cancel\",\"id\":7}\n"[..], 10),
            (b"xxxxxxxxxxxxxxxxxxxxxxxxxxx", 10),
            (b"{\"type\":\"quit\"}\n", 100),
            (b"{\"type\":\"cancel\",\"id\":7,\"more\":1}\n", 100),
            (b"\xff\xfe\n", 100),
            (b"{\"type\"", 100),
        ] {
            let mut receiver = Receiver::new(sent, max);
            assert!(receiver.receive::<FromHelper>().await.is_err());
        }
    }

    #[test]
    fn replies_can_be_told_apart() {
        for reply in [
            Reply::done(serde_json::json!({ "failed": "no" })),
            Reply::failed("done"),
        ] {
            let text = serde_json::to_string(&reply).expect("write");
            assert_eq!(serde_json::from_str::<Reply>(&text).expect("read"), reply);
        }
    }
}
