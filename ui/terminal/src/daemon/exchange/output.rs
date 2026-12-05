//! Client-side framing for the binary PTY stream.
use std::io;

use octarium_api::{BackendError, ErrorCode};
use octarium_protocol::{InputResult, OUTPUT_WINDOW_BYTES, OutputMessage};
use octarium_transport::{FRAME_WRITE_TIMEOUT, TransportError};
use octarium_wire::{pty::WirePtyOutputMetadata, schema_is_supported};

use octarium_client_ipc::UnixHalf;

pub mod attach;

#[cfg(test)]
mod tests;

pub struct Input {
    pub sequence: u64,
    pub bytes: Vec<u8>,
}

/// Send the drain captured by the host, returning consumed credit before input.
/// A failed frame ends the drain and must not be replayed on this stream.
pub async fn send(
    writer: &mut UnixHalf,
    consumed: Option<(u64, u64)>,
    input: Option<Input>,
) -> Result<(), TransportError> {
    let consumed = consumed.map(|(generation, next)| OutputMessage::Consumed { generation, next });
    let input = input.map(|Input { sequence, bytes }| OutputMessage::InputData { sequence, bytes });
    for message in [consumed, input].into_iter().flatten() {
        let frame = message
            .encode()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        writer.send(&frame, FRAME_WRITE_TIMEOUT).await?;
    }
    Ok(())
}

pub enum OutputEvent {
    Ready {
        stream: u64,
        generation: u64,
        first: u64,
        cursor: u64,
        prelude: Vec<u8>,
    },
    Data {
        generation: u64,
        offset: u64,
        bytes: Vec<u8>,
    },
    Gap {
        generation: u64,
        next: u64,
        prelude: Vec<u8>,
    },
    Metadata(Box<WirePtyOutputMetadata>),
    End,
    InputResult {
        sequence: u64,
        result: InputResult,
    },
}

pub struct Decoder {
    generation: u64,
    next: u64,
    ended: bool,
}

impl Decoder {
    pub fn ready(frame: &[u8]) -> Result<(Self, OutputEvent), BackendError> {
        let message = OutputMessage::decode(frame)
            .map_err(|_| BackendError::new(ErrorCode::InvalidInput, "invalid PTY output Ready"))?;
        let OutputMessage::Ready {
            stream,
            generation,
            first,
            cursor,
            window,
            prelude,
            ..
        } = message
        else {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "PTY output attach refused",
            ));
        };
        if generation != 1 || window != OUTPUT_WINDOW_BYTES {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "unsupported PTY output window",
            ));
        }
        Ok((
            Self {
                generation,
                next: cursor,
                ended: false,
            },
            OutputEvent::Ready {
                stream,
                generation,
                first,
                cursor,
                prelude,
            },
        ))
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    pub fn cursor(&self) -> u64 {
        self.next
    }

    pub fn decode(&mut self, frame: &[u8]) -> Result<OutputEvent, String> {
        let message = OutputMessage::decode(frame).map_err(|_| "invalid PTY output frame")?;
        let cursor_violation = "PTY output cursor or message order violation";
        match message {
            OutputMessage::InputResult { sequence, result } => {
                Ok(OutputEvent::InputResult { sequence, result })
            }
            OutputMessage::Data {
                generation,
                offset,
                bytes,
            } if !self.ended && generation == self.generation && offset == self.next => {
                self.next = offset
                    .checked_add(bytes.len() as u64)
                    .ok_or(cursor_violation)?;
                Ok(OutputEvent::Data {
                    generation,
                    offset,
                    bytes,
                })
            }
            OutputMessage::Gap {
                generation,
                from,
                next,
                prelude,
            } if !self.ended
                && self.generation.checked_add(1) == Some(generation)
                && from == self.next
                && next >= from =>
            {
                self.generation = generation;
                self.next = next;
                Ok(OutputEvent::Gap {
                    generation,
                    next,
                    prelude,
                })
            }
            OutputMessage::Metadata(bytes) => {
                let metadata: WirePtyOutputMetadata =
                    serde_json::from_slice(&bytes).map_err(|_| "invalid PTY output metadata")?;
                if !schema_is_supported(metadata.schema) {
                    return Err("PTY output metadata schema mismatch".into());
                }
                Ok(OutputEvent::Metadata(Box::new(metadata)))
            }
            OutputMessage::End { generation, next }
                if !self.ended && generation == self.generation && next == self.next =>
            {
                self.ended = true;
                Ok(OutputEvent::End)
            }
            OutputMessage::Error(code) => Err(format!("PTY output refused: {code:?}")),
            _ => Err(cursor_violation.into()),
        }
    }
}
