//! Opt-in cost evaluation with historical and production Chunk encodings.
//! No sockets, user data, or extra dependencies.
use std::{
    hint::black_box,
    time::{Duration, Instant},
};

use morino_protocol::{
    CHUNK_REASSEMBLY_TIMEOUT, ChannelId, ChunkAssembler, ChunkFrame, ChunkTarget, FrameKind,
    Limits, decode_payload, deserialize, encode, encode_payload, serialize, split_borrowed,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Snapshot {
    revision: u64,
    messages: Vec<Message>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Message {
    id: u64,
    text: String,
    arguments: Value,
    raw: Value,
}

// A benchmark-only length-prefixed JSON metadata + raw-byte body. This is NOT
// valid protocol-4 Chunk JSON, even though existing framing checks are reused.
#[derive(Serialize, Deserialize)]
struct Metadata {
    target: ChunkTarget,
    transfer: u64,
    index: u32,
    total: u32,
    total_bytes: u64,
}

#[derive(Clone, Copy, Debug)]
enum Representation {
    NumericJson,
    ExperimentalRaw,
    ProductionBinary,
}

#[derive(Default)]
struct Costs {
    serialize: Duration,
    encode: Duration,
    decode: Duration,
    assemble: Duration,
    snapshot_decode: Duration,
    framed_bytes: usize,
    chunks: usize,
}

impl Costs {
    fn pipeline_ms(&self) -> f64 {
        ms(self.serialize + self.encode + self.decode + self.assemble + self.snapshot_decode)
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn fixture(target: usize) -> Snapshot {
    let text = "ordinary transcript text; quote=\" slash=\\ newline=\n 中文🦀 ".repeat(24);
    let raw = json!({"role":"tool", "result":text, "details":{"ok":true,"rows":[1,2,3]}});
    let prototype = Message {
        id: 0,
        text,
        arguments: json!({"path":"synthetic/file.rs","range":[12,48],"pattern":"a\\b\n\"c"}),
        raw,
    };
    let row_bytes = serialize(&prototype).unwrap().len();
    let messages = (0..target.div_ceil(row_bytes))
        .map(|id| Message {
            id: id as u64,
            text: prototype.text.clone(),
            arguments: prototype.arguments.clone(),
            raw: prototype.raw.clone(),
        })
        .collect();
    Snapshot {
        revision: 17,
        messages,
    }
}

fn round_trip(snapshot: &Snapshot, representation: Representation) -> (Costs, usize) {
    let limits = Limits::default();
    let mut costs = Costs::default();
    let start = Instant::now();
    let bytes = serialize(black_box(snapshot)).unwrap();
    costs.serialize = start.elapsed();
    let target = ChunkTarget::Event(7);
    let mut assembler = ChunkAssembler::for_connection(8, CHUNK_REASSEMBLY_TIMEOUT, &limits);
    let mut completed = None;
    for chunk in split_borrowed(&target, 23, &bytes).unwrap() {
        let start = Instant::now();
        let encoded = match representation {
            Representation::NumericJson => {
                encode(FrameKind::Chunk, ChannelId::CONTROL, &chunk, &limits).unwrap()
            }
            Representation::ProductionBinary => {
                morino_protocol::encode_chunk(&chunk, &limits).unwrap()
            }
            Representation::ExperimentalRaw => {
                let metadata = Metadata {
                    target: chunk.target.clone(),
                    transfer: chunk.transfer,
                    index: chunk.index,
                    total: chunk.total,
                    total_bytes: chunk.total_bytes,
                };
                let metadata = serialize(&metadata).unwrap();
                let mut payload = Vec::with_capacity(4 + metadata.len() + chunk.data.len());
                payload.extend_from_slice(&(metadata.len() as u32).to_be_bytes());
                payload.extend_from_slice(&metadata);
                payload.extend_from_slice(chunk.data);
                // Includes an extra payload-to-frame copy, not a zero-copy best case.
                encode_payload(FrameKind::Chunk, ChannelId::CONTROL, &payload, &limits).unwrap()
            }
        };
        costs.encode += start.elapsed();
        costs.framed_bytes += encoded.len();
        costs.chunks += 1;
        let start = Instant::now();
        let (_, payload) = decode_payload(black_box(&encoded), &limits).unwrap();
        let decoded: ChunkFrame = match representation {
            Representation::NumericJson => deserialize(payload).unwrap(),
            Representation::ProductionBinary => {
                morino_protocol::decode_chunk(payload, &limits).unwrap()
            }
            Representation::ExperimentalRaw => {
                let length = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
                let metadata: Metadata = deserialize(&payload[4..4 + length]).unwrap();
                ChunkFrame {
                    target: metadata.target,
                    transfer: metadata.transfer,
                    index: metadata.index,
                    total: metadata.total,
                    total_bytes: metadata.total_bytes,
                    data: payload[4 + length..].to_vec(),
                }
            }
        };
        costs.decode += start.elapsed();
        let start = Instant::now();
        let result = assembler.push(decoded, Instant::now()).unwrap();
        costs.assemble += start.elapsed();
        if let Some(result) = result {
            assert!(completed.replace(result).is_none());
        }
    }
    let completed = completed.unwrap();
    assert_eq!(completed.target, target);
    assert_eq!(completed.bytes, bytes);
    let start = Instant::now();
    let restored: Snapshot = deserialize(black_box(&completed.bytes)).unwrap();
    costs.snapshot_decode = start.elapsed();
    assert_eq!(&restored, snapshot);
    // Deep equality and final object drops deliberately outside timed phases.
    black_box(restored);
    (costs, bytes.len())
}

#[test]
fn experimental_representation_preserves_fixture_bytes() {
    for size in [0, 65536, 131072] {
        let snapshot = fixture(size);
        round_trip(&snapshot, Representation::NumericJson);
        round_trip(&snapshot, Representation::ExperimentalRaw);
        round_trip(&snapshot, Representation::ProductionBinary);
    }
}

#[test]
#[ignore = "manual release cost evaluation; no timing threshold or native-memory claim"]
fn evaluate_chunk_representation_cost() {
    assert!(
        !black_box(cfg!(debug_assertions)),
        "run this evaluation with --release"
    );
    println!(
        "shape=snapshot-like-not-WireDTO raw=experimental-not-protocol4 phases=single-thread-streamed no-network no-queue no-allocation-counter"
    );
    println!(
        "pipeline=sum(serialize,encode,chunk_decode,assemble,snapshot_decode); excludes fixture/equality/final drops"
    );
    for target in [64 * 1024, 1024 * 1024, 8 * 1024 * 1024, 32 * 1024 * 1024] {
        let snapshot = fixture(target);
        // Warm both implementations; do not retain a vector of encoded frames.
        round_trip(&snapshot, Representation::NumericJson);
        round_trip(&snapshot, Representation::ExperimentalRaw);
        let mut numeric = Vec::new();
        let mut raw = Vec::new();
        for trial in 0..5 {
            // Alternate order to reduce warm-cache / scheduling order bias.
            let order = if trial % 2 == 0 {
                [Representation::NumericJson, Representation::ExperimentalRaw]
            } else {
                [Representation::ExperimentalRaw, Representation::NumericJson]
            };
            for representation in order {
                let (costs, source) = round_trip(&snapshot, representation);
                println!(
                    "target={target} trial={trial} mode={representation:?} source={source} framed={} expansion={:.4} chunks={} serialize_ms={:.3} encode_ms={:.3} chunk_decode_ms={:.3} assemble_ms={:.3} snapshot_decode_ms={:.3} pipeline_ms={:.3}",
                    costs.framed_bytes,
                    costs.framed_bytes as f64 / source as f64,
                    costs.chunks,
                    ms(costs.serialize),
                    ms(costs.encode),
                    ms(costs.decode),
                    ms(costs.assemble),
                    ms(costs.snapshot_decode),
                    costs.pipeline_ms()
                );
                match representation {
                    Representation::NumericJson => numeric.push(costs.pipeline_ms()),
                    Representation::ExperimentalRaw => raw.push(costs.pipeline_ms()),
                    Representation::ProductionBinary => unreachable!(),
                }
            }
        }
        numeric.sort_by(f64::total_cmp);
        raw.sort_by(f64::total_cmp);
        println!(
            "SUMMARY target={target} numeric_median_ms={:.3} raw_median_ms={:.3} speedup={:.3} numeric_range={:.3}..{:.3} raw_range={:.3}..{:.3}",
            numeric[2],
            raw[2],
            numeric[2] / raw[2],
            numeric[0],
            numeric[4],
            raw[0],
            raw[4]
        );
    }
}

#[test]
#[ignore = "manual release production codec comparison; no native-memory claim"]
fn evaluate_production_binary_chunk_cost() {
    assert!(!black_box(cfg!(debug_assertions)), "run with --release");
    for size in [65536, 1 << 20, 8 << 20, 32 << 20] {
        let snapshot = fixture(size);
        for representation in [
            Representation::NumericJson,
            Representation::ProductionBinary,
        ] {
            round_trip(&snapshot, representation);
        }
        let mut numeric = Vec::new();
        let mut binary = Vec::new();
        for trial in 0..5 {
            let order = if trial % 2 == 0 {
                [
                    Representation::NumericJson,
                    Representation::ProductionBinary,
                ]
            } else {
                [
                    Representation::ProductionBinary,
                    Representation::NumericJson,
                ]
            };
            for representation in order {
                let (cost, source) = round_trip(&snapshot, representation);
                println!(
                    "production size={size} trial={trial} mode={representation:?} source={source} framed={} pipeline_ms={:.3} encode_ms={:.3} chunk_decode_ms={:.3}",
                    cost.framed_bytes,
                    cost.pipeline_ms(),
                    ms(cost.encode),
                    ms(cost.decode)
                );
                match representation {
                    Representation::NumericJson => numeric.push(cost.pipeline_ms()),
                    Representation::ProductionBinary => binary.push(cost.pipeline_ms()),
                    Representation::ExperimentalRaw => unreachable!(),
                }
            }
        }
        numeric.sort_by(f64::total_cmp);
        binary.sort_by(f64::total_cmp);
        println!(
            "PRODUCTION_SUMMARY size={size} numeric_median_ms={:.3} binary_median_ms={:.3} speedup={:.3}",
            numeric[2],
            binary[2],
            numeric[2] / binary[2]
        );
    }
}
