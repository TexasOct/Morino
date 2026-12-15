use serde_json::Value;

use super::{decode::decode_record, event::PiEvent};

pub const MAX_RPC_RECORD_BYTES: usize = 16 * 1024 * 1024;
// Twelve 20 MiB sources occupy about 320 MiB after base64 encoding.
pub(crate) const MAX_IMAGE_RPC_RECORD_BYTES: usize = 384 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum DecodedRecord {
    Response(RpcResponse),
    Event(Box<PiEvent>),
    Unknown(Value),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RpcResponse {
    pub id: Option<String>,
    pub command: Option<String>,
    pub success: bool,
    pub data: Option<Value>,
    pub error: Option<String>,
    pub raw: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FrameResult {
    Record(DecodedRecord),
    Malformed {
        line: String,
        error: String,
        raw_bytes: usize,
    },
    Oversized,
}

#[derive(Debug)]
pub struct JsonlDecoder {
    buffer: Vec<u8>,
    max_record_bytes: usize,
    discarding: bool,
}

impl Default for JsonlDecoder {
    fn default() -> Self {
        Self::new(MAX_RPC_RECORD_BYTES)
    }
}

impl JsonlDecoder {
    pub fn new(max_record_bytes: usize) -> Self {
        Self {
            buffer: Vec::new(),
            max_record_bytes,
            discarding: false,
        }
    }

    pub(crate) fn permit_image_records(&mut self) {
        self.max_record_bytes = self.max_record_bytes.max(MAX_IMAGE_RPC_RECORD_BYTES);
    }

    pub(crate) fn buffered_bytes(&self) -> usize {
        self.buffer.len()
    }
    pub(crate) fn max_record_bytes(&self) -> usize {
        self.max_record_bytes
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<FrameResult> {
        self.push_with(chunk, |frame, _| frame)
    }

    /// Decode while reporting the original wire size of each emitted record.
    ///
    /// The charge is counted before the trailing CR is stripped and excludes
    /// the LF separator, so it is the exact number of source bytes the record
    /// occupied. `Oversized` carries the zero sentinel: the decoder no longer
    /// knows the discarded length, so its reader charges the diagnostic it
    /// emits instead.
    pub(crate) fn push_charged(&mut self, chunk: &[u8]) -> Vec<(FrameResult, usize)> {
        self.push_with(chunk, |frame, source_bytes| (frame, source_bytes))
    }

    fn push_with<T>(
        &mut self,
        chunk: &[u8],
        mut project: impl FnMut(FrameResult, usize) -> T,
    ) -> Vec<T> {
        let mut results = Vec::new();
        for &byte in chunk {
            if self.discarding {
                if byte == b'\n' {
                    self.discarding = false;
                }
                continue;
            }

            if byte == b'\n' {
                let mut line = std::mem::take(&mut self.buffer);
                let source_bytes = line.len();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.is_empty() {
                    continue;
                }
                let raw_bytes = line.len();
                match String::from_utf8(line) {
                    Ok(text) => match serde_json::from_str::<Value>(&text) {
                        Ok(value) => results.push(project(
                            FrameResult::Record(decode_record(value)),
                            source_bytes,
                        )),
                        Err(error) => results.push(project(
                            FrameResult::Malformed {
                                line: text,
                                error: error.to_string(),
                                raw_bytes,
                            },
                            source_bytes,
                        )),
                    },
                    Err(error) => results.push(project(
                        FrameResult::Malformed {
                            line: String::from_utf8_lossy(error.as_bytes()).into_owned(),
                            error: "record is not valid UTF-8".into(),
                            raw_bytes,
                        },
                        source_bytes,
                    )),
                }
            } else if self.buffer.len() == self.max_record_bytes {
                self.buffer = Vec::new();
                self.discarding = true;
                results.push(project(FrameResult::Oversized, 0));
            } else {
                if self.buffer.len() == self.buffer.capacity() {
                    // Clamp the growth request so implicit Vec rounding cannot
                    // reserve past a non-power-of-two record limit.
                    let target = self
                        .buffer
                        .capacity()
                        .saturating_mul(2)
                        .max(8)
                        .min(self.max_record_bytes);
                    self.buffer.reserve_exact(target - self.buffer.len());
                }
                self.buffer.push(byte);
            }
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::{DecodedRecord, FrameResult, JsonlDecoder, MAX_RPC_RECORD_BYTES, PiEvent};

    #[test]
    fn charged_frames_report_exact_source_bytes_across_split_chunks_and_tail_flush() {
        let mut decoder = JsonlDecoder::new(16);
        let valid = br#"{"a":1}"#;
        let malformed = b"not json";
        let mut input = Vec::new();
        input.extend_from_slice(valid);
        input.extend_from_slice(b"\r\n");
        input.extend_from_slice(malformed);
        input.extend_from_slice(b"\n");

        let mut charged = Vec::new();
        for chunk in input.chunks(3) {
            charged.extend(decoder.push_charged(chunk));
        }
        assert_eq!(charged.len(), 2);
        let (FrameResult::Record(DecodedRecord::Unknown(value)), record_bytes) = &charged[0] else {
            panic!("valid record missing")
        };
        assert_eq!(value["a"], 1);
        // The LF separator is excluded but the stripped CR stays in the charge.
        assert_eq!(*record_bytes, valid.len() + 1);
        let (FrameResult::Malformed { raw_bytes, .. }, malformed_bytes) = &charged[1] else {
            panic!("malformed record missing")
        };
        assert_eq!(*malformed_bytes, malformed.len());
        assert_eq!(*raw_bytes, malformed.len());

        // A tail flush reuses the charged path: the synthetic LF is not source
        // bytes and the unterminated record's own bytes are.
        let tail = br#"{"tail":true}"#;
        assert!(decoder.push_charged(tail).is_empty());
        let flushed = decoder.push_charged(b"\n");
        assert_eq!(flushed.len(), 1);
        let (FrameResult::Record(DecodedRecord::Unknown(value)), tail_bytes) = &flushed[0] else {
            panic!("unterminated record missing")
        };
        assert_eq!(value["tail"], true);
        assert_eq!(*tail_bytes, tail.len());
        assert_eq!(decoder.buffered_bytes(), 0);
        assert!(decoder.push_charged(b"\n").is_empty());
    }

    #[test]
    fn oversized_frames_carry_the_zero_source_sentinel() {
        let mut decoder = JsonlDecoder::new(2);
        let charged = decoder.push_charged(b"xxxxx");
        assert_eq!(charged.len(), 1);
        assert!(matches!(charged[0], (FrameResult::Oversized, 0)));
    }

    #[test]
    fn image_budget_retains_a_record_larger_than_the_plain_session_limit() {
        let data = "a".repeat(MAX_RPC_RECORD_BYTES + 1024);
        let mut record =
            serde_json::to_vec(&serde_json::json!({"type":"message_start", "message":{
                "role":"user", "content":[{"type":"image", "mimeType":"image/png", "data":data}]
            }}))
            .unwrap();
        record.push(b'\n');
        let mut plain = JsonlDecoder::default();
        assert_eq!(plain.max_record_bytes(), 16 * 1024 * 1024);
        assert_eq!(plain.push(&record), vec![FrameResult::Oversized]);
        let mut images = JsonlDecoder::default();
        images.permit_image_records();
        assert_eq!(images.max_record_bytes(), 384 * 1024 * 1024);
        let frames: Vec<_> = record
            .chunks(8192)
            .flat_map(|chunk| images.push(chunk))
            .collect();
        assert_eq!(frames.len(), 1);
        let FrameResult::Record(DecodedRecord::Event(event)) = &frames[0] else {
            panic!("image record missing");
        };
        let PiEvent::MessageStart { message } = event.as_ref() else {
            panic!("wrong image event");
        };
        assert_eq!(
            message.raw.value()["content"][0]["data"]
                .as_str()
                .unwrap()
                .len(),
            MAX_RPC_RECORD_BYTES + 1024
        );
    }

    #[test]
    fn malformed_raw_byte_count_precedes_lossy_utf8_and_preserves_transcript_line() {
        let mut decoder = JsonlDecoder::default();
        let records = decoder.push(b"\xffPRIVATE_WIRE_SENTINEL\r\n");
        let FrameResult::Malformed {
            line,
            error,
            raw_bytes,
        } = &records[0]
        else {
            panic!("malformed expected")
        };
        assert_eq!(*raw_bytes, b"\xffPRIVATE_WIRE_SENTINEL".len());
        assert_eq!(line, "\u{fffd}PRIVATE_WIRE_SENTINEL");
        assert_eq!(error, "record is not valid UTF-8");
        assert!(line.len() > *raw_bytes);
    }

    #[test]
    fn partial_record_staging_growth_stays_within_non_power_of_two_limit() {
        let mut decoder = JsonlDecoder::new(13);
        let record = b"{\"a\":1}     \r";
        assert_eq!(record.len(), 13);
        for chunk in record.chunks(3) {
            assert!(decoder.push_charged(chunk).is_empty());
            assert!(
                decoder.buffer.capacity() <= 13,
                "implicit growth reserved {} bytes for a 13-byte limit",
                decoder.buffer.capacity()
            );
        }
        assert_eq!(decoder.buffered_bytes(), 13);

        let frames = decoder.push_charged(b"\n");
        assert_eq!(frames.len(), 1);
        let (FrameResult::Record(DecodedRecord::Unknown(value)), source_bytes) = &frames[0] else {
            panic!("exact-length record missing")
        };
        assert_eq!(value["a"], 1);
        assert_eq!(*source_bytes, 13);
        assert_eq!(decoder.buffered_bytes(), 0);

        let oversized = decoder.push_charged(&[b'x'; 14]);
        assert_eq!(oversized.len(), 1);
        assert!(matches!(oversized[0], (FrameResult::Oversized, 0)));
        assert_eq!(decoder.buffered_bytes(), 0);
        assert_eq!(decoder.buffer.capacity(), 0);

        assert!(decoder.push_charged(b"still-discarding").is_empty());
        assert_eq!(decoder.buffer.capacity(), 0);

        let frames = decoder.push_charged(b"\n{\"ok\":1}\n");
        assert_eq!(frames.len(), 1);
        let (FrameResult::Record(DecodedRecord::Unknown(value)), source_bytes) = &frames[0] else {
            panic!("record after oversized line missing")
        };
        assert_eq!(value["ok"], 1);
        assert_eq!(*source_bytes, 8);
    }

    #[test]
    fn zero_and_one_byte_caps_report_one_oversize_per_rejected_line() {
        let mut zero = JsonlDecoder::new(0);
        let frames = zero.push_charged(b"abc\n{\"ok\":1}\n");
        assert_eq!(frames.len(), 2);
        assert!(matches!(frames[0], (FrameResult::Oversized, 0)));
        assert!(matches!(frames[1], (FrameResult::Oversized, 0)));
        assert_eq!(zero.buffered_bytes(), 0);
        assert_eq!(zero.buffer.capacity(), 0);

        let mut one = JsonlDecoder::new(1);
        let frames = one.push_charged(b"0\n");
        assert_eq!(frames.len(), 1);
        let (FrameResult::Record(DecodedRecord::Unknown(value)), source_bytes) = &frames[0] else {
            panic!("one-byte exact record missing")
        };
        assert_eq!(value.as_i64(), Some(0));
        assert_eq!(*source_bytes, 1);
        assert_eq!(one.buffered_bytes(), 0);

        let oversized = one.push_charged(b"ab\n");
        assert_eq!(oversized.len(), 1);
        assert!(matches!(oversized[0], (FrameResult::Oversized, 0)));
    }

    #[test]
    fn oversized_line_releases_the_buffer_and_later_records_still_decode() {
        let mut decoder = JsonlDecoder::new(16);
        let exact = br#"{"a":1}         "#;
        assert_eq!(exact.len(), decoder.max_record_bytes());
        for chunk in exact.chunks(5) {
            assert!(decoder.push(chunk).is_empty());
        }
        assert_eq!(decoder.buffered_bytes(), 16);
        let frames = decoder.push(b"\n");
        assert_eq!(frames.len(), 1);
        let FrameResult::Record(DecodedRecord::Unknown(value)) = &frames[0] else {
            panic!("exact-length record missing")
        };
        assert_eq!(value["a"], 1);

        assert!(decoder.push(&[b'x'; 16]).is_empty());
        assert!(decoder.buffer.capacity() > 0);

        assert_eq!(decoder.push(b"x"), vec![FrameResult::Oversized]);
        assert_eq!(decoder.buffer.capacity(), 0);

        assert!(decoder.push(b"still-discarding").is_empty());
        assert_eq!(decoder.buffer.capacity(), 0);

        let frames = decoder.push(b"\n{\"ok\":1}\n");
        assert_eq!(frames.len(), 1);
        let FrameResult::Record(DecodedRecord::Unknown(value)) = &frames[0] else {
            panic!("record after oversized line missing")
        };
        assert_eq!(value["ok"], 1);
    }
}
