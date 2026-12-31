//! ADR-0010: the control link's frames are acc documents on binary WebSocket messages.
//!
//! The fixed frame vocabulary (`Frame` and everything it reaches) is the declared acc layout
//! (`AccWire`): positional fields, one presence bitmap for the optionals, no field names.
//! Every value-bearing field is a `Payload` (an `acc::Value` written inline with acc's variant
//! layer, ADR-0011); no frame field is a `serde_json::Value`. `FRAME_ACC_VERSION` is the frame
//! schema identity: the layout is positional, so any shape change bumps it and the JSON fallback
//! carries the mismatch.

use std::fmt;

use acc::{
    Decode, Encode, Error, FieldDesc, Options, Reader, Schema, TypeDesc, TypedCell, VariantDesc,
    Writer,
};
use induction_protocol::Encoding;

use crate::{
    Attachment, CallKind, CodeRef, Frame, HostResult, NodeClass, Payload, ToolCall, ToolResult,
};

/// Frame schema identity (ADR-0010 §4, ADR-0011). Bump on any change to `Frame` or a reachable
/// type. 2: the payload is an inline variant value instead of a bytes cell. 3: every value
/// field (op args/instruction/job, tool/host outcome) is a `Payload` instead of `serde_json::Value`.
/// 4: tag 1 of `ToolCall.encoding` means acc (the binary codec is acc now; induction ADR-0004).
pub const FRAME_ACC_VERSION: u16 = 4;

/// Why a frame could not be encoded or decoded as acc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameCodecError {
    message: String,
}

impl fmt::Display for FrameCodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FrameCodecError {}

impl From<Error> for FrameCodecError {
    fn from(err: Error) -> Self {
        Self {
            message: err.to_string(),
        }
    }
}

/// Encode one frame as a framed acc document (`VERSION` byte + value).
pub fn encode_frame_acc(frame: &Frame) -> Result<Vec<u8>, FrameCodecError> {
    let mut out = Vec::new();
    encode_frame_acc_into(frame, &mut out)?;
    Ok(out)
}

/// [`encode_frame_acc`] into a caller-owned buffer, reusing its allocation across frames.
pub fn encode_frame_acc_into(
    frame: &Frame,
    out: &mut Vec<u8>,
) -> Result<(), FrameCodecError> {
    let mut w = acc::Writer::with_buffer(std::mem::take(out));
    let result = (|| -> Result<(), FrameCodecError> {
        w.put_u8(acc::VERSION);
        frame.encode(&mut w)?;
        Ok(())
    })();
    *out = w.into_vec();
    result
}

/// Decode one framed acc document back into a frame.
pub fn decode_frame_acc(bytes: &[u8]) -> Result<Frame, FrameCodecError> {
    Ok(acc::decode_frame::<Frame>(bytes)?)
}

static PAYLOAD_DESC: TypeDesc = TypeDesc {
    name: "Payload",
    is_enum: false,
    children: false,
    fields: &[FieldDesc {
        name: "value",
        ty: "variant",
        optional: false,
        child: None,
    }],
    variants: &[],
};

static TOOL_CALL_DESC: TypeDesc = TypeDesc {
    name: "ToolCall",
    is_enum: false,
    children: false,
    fields: &[
        FieldDesc {
            name: "call_id",
            ty: "String",
            optional: false,
            child: None,
        },
        FieldDesc {
            name: "requires",
            ty: "NodeClass",
            optional: false,
            child: Some(<NodeClass as Schema>::desc),
        },
        FieldDesc {
            name: "kind",
            ty: "CallKind",
            optional: false,
            child: Some(<CallKind as Schema>::desc),
        },
        FieldDesc {
            name: "stream",
            ty: "Option<String>",
            optional: true,
            child: None,
        },
        FieldDesc {
            name: "executor",
            ty: "String",
            optional: false,
            child: None,
        },
        FieldDesc {
            name: "entry",
            ty: "String",
            optional: false,
            child: None,
        },
        FieldDesc {
            name: "language",
            ty: "String",
            optional: false,
            child: None,
        },
        FieldDesc {
            name: "encoding",
            ty: "induction_protocol::Encoding",
            optional: false,
            child: None,
        },
        FieldDesc {
            name: "args",
            ty: "Payload",
            optional: false,
            child: Some(<Payload as Schema>::desc),
        },
        FieldDesc {
            name: "code",
            ty: "CodeRef",
            optional: false,
            child: Some(<CodeRef as Schema>::desc),
        },
    ],
    variants: &[],
};

static TOOL_RESULT_DESC: TypeDesc = TypeDesc {
    name: "ToolResult",
    is_enum: false,
    children: false,
    fields: &[
        FieldDesc {
            name: "call_id",
            ty: "String",
            optional: false,
            child: None,
        },
        FieldDesc {
            name: "outcome",
            ty: "Result<Payload, String>",
            optional: false,
            child: None,
        },
    ],
    variants: &[],
};

static HOST_RESULT_DESC: TypeDesc = TypeDesc {
    name: "HostResult",
    is_enum: false,
    children: false,
    fields: &[
        FieldDesc {
            name: "host_call_id",
            ty: "String",
            optional: false,
            child: None,
        },
        FieldDesc {
            name: "outcome",
            ty: "Result<Payload, String>",
            optional: false,
            child: None,
        },
    ],
    variants: &[],
};

static ATTACHMENT_DESC: TypeDesc = TypeDesc {
    name: "Attachment",
    is_enum: false,
    children: false,
    fields: &[
        FieldDesc {
            name: "name",
            ty: "String",
            optional: false,
            child: None,
        },
        FieldDesc {
            name: "media",
            ty: "String",
            optional: false,
            child: None,
        },
        FieldDesc {
            name: "bytes",
            ty: "Vec<u8>",
            optional: false,
            child: None,
        },
    ],
    variants: &[],
};

// ---------------------------------------------------------------------------------------------
// Schema impls for the types that cannot derive (foreign or dynamic fields)
// ---------------------------------------------------------------------------------------------

impl Schema for Payload {
    fn desc() -> &'static TypeDesc {
        &PAYLOAD_DESC
    }
}

impl Schema for ToolCall {
    fn desc() -> &'static TypeDesc {
        &TOOL_CALL_DESC
    }
}

impl Schema for ToolResult {
    fn desc() -> &'static TypeDesc {
        &TOOL_RESULT_DESC
    }
}

impl Schema for HostResult {
    fn desc() -> &'static TypeDesc {
        &HOST_RESULT_DESC
    }
}

impl Schema for Attachment {
    fn desc() -> &'static TypeDesc {
        &ATTACHMENT_DESC
    }
}

// ---------------------------------------------------------------------------------------------
// Payload: one acc variant value, inline in the frame (ADR-0011)
// ---------------------------------------------------------------------------------------------

impl Encode for Payload {
    fn encode(&self, w: &mut Writer) -> Result<(), Error> {
        self.0.encode_typed_cell(w, &Options::default(), 1)
    }
}

impl Decode for Payload {
    fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        acc::Value::decode_typed_cell(r, &Options::default(), 1).map(Payload)
    }
}

// ---------------------------------------------------------------------------------------------
// Attachment: name + media + length-prefixed raw bytes (not a varint per byte)
// ---------------------------------------------------------------------------------------------

impl Encode for Attachment {
    fn encode(&self, w: &mut Writer) -> Result<(), Error> {
        self.name.encode(w)?;
        self.media.encode(w)?;
        w.put_usize(self.bytes.len());
        w.put_raw(&self.bytes);
        Ok(())
    }
}

impl Decode for Attachment {
    fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        let name = String::decode(r)?;
        let media = String::decode(r)?;
        let len = r.get_usize()?;
        let bytes = r.get_slice(len)?.to_vec();
        Ok(Attachment { name, media, bytes })
    }
}

// ---------------------------------------------------------------------------------------------
// ToolCall: manual because `encoding` is induction-protocol's enum (foreign trait/type pair)
// ---------------------------------------------------------------------------------------------

/// Wire tag for the pipe codec declaration: 0 = json, 1 = acc.
fn encode_encoding(encoding: Encoding, w: &mut Writer) -> Result<(), Error> {
    w.put_u8(match encoding {
        Encoding::Json => 0,
        Encoding::Acc => 1,
    });
    Ok(())
}

fn decode_encoding(r: &mut Reader<'_>) -> Result<Encoding, Error> {
    match r.get_u8()? {
        0 => Ok(Encoding::Json),
        1 => Ok(Encoding::Acc),
        tag => Err(Error::Tag(tag, "Encoding")),
    }
}

impl Encode for ToolCall {
    fn encode(&self, w: &mut Writer) -> Result<(), Error> {
        // The derived layout: presence bits (one optional field), then fields in declaration
        // order with only the present optionals written.
        let bits = u64::from(self.stream.is_some());
        acc::write_bits(w, bits, 1);
        self.call_id.encode(w)?;
        self.requires.encode(w)?;
        self.kind.encode(w)?;
        if let Some(stream) = &self.stream {
            stream.encode(w)?;
        }
        self.executor.encode(w)?;
        self.entry.encode(w)?;
        self.language.encode(w)?;
        encode_encoding(self.encoding, w)?;
        <Payload as Encode>::encode(&self.args, w)?;
        self.code.encode(w)?;
        Ok(())
    }
}

impl Decode for ToolCall {
    fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        let bits = acc::read_bits(r, 1)?;
        let call_id = String::decode(r)?;
        let requires = NodeClass::decode(r)?;
        let kind = CallKind::decode(r)?;
        let stream = if bits & 1 == 1 {
            Some(String::decode(r)?)
        } else {
            None
        };
        let executor = String::decode(r)?;
        let entry = String::decode(r)?;
        let language = String::decode(r)?;
        let encoding = decode_encoding(r)?;
        let args = <Payload as Decode>::decode(r)?;
        let code = CodeRef::decode(r)?;
        Ok(ToolCall {
            call_id,
            requires,
            kind,
            stream,
            executor,
            entry,
            language,
            encoding,
            args,
            code,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// ToolResult / HostResult: manual because `outcome` is `Result<Payload, String>`
// ---------------------------------------------------------------------------------------------

fn encode_outcome(outcome: &Result<Payload, String>, w: &mut Writer) -> Result<(), Error> {
    match outcome {
        Ok(value) => {
            w.put_u8(0);
            <Payload as Encode>::encode(value, w)
        }
        Err(message) => {
            w.put_u8(1);
            message.encode(w)
        }
    }
}

fn decode_outcome(r: &mut Reader<'_>) -> Result<Result<Payload, String>, Error> {
    match r.get_u8()? {
        0 => Ok(Ok(<Payload as Decode>::decode(r)?)),
        1 => Ok(Err(String::decode(r)?)),
        tag => Err(Error::Tag(tag, "outcome")),
    }
}

impl Encode for ToolResult {
    fn encode(&self, w: &mut Writer) -> Result<(), Error> {
        self.call_id.encode(w)?;
        encode_outcome(&self.outcome, w)
    }
}

impl Decode for ToolResult {
    fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        let call_id = String::decode(r)?;
        let outcome = decode_outcome(r)?;
        Ok(ToolResult { call_id, outcome })
    }
}

impl Encode for HostResult {
    fn encode(&self, w: &mut Writer) -> Result<(), Error> {
        self.host_call_id.encode(w)?;
        encode_outcome(&self.outcome, w)
    }
}

impl Decode for HostResult {
    fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        let host_call_id = String::decode(r)?;
        let outcome = decode_outcome(r)?;
        Ok(HostResult {
            host_call_id,
            outcome,
        })
    }
}

// Keep the descriptor names referenced so a future schema dump sees them.
#[allow(dead_code)]
const _: &[VariantDesc] = &[];
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::job::{Job, Mode, OnError, Op, Placement, ResourceKind, ResourceReq, Scope};
    use serde_json::Value as JsonValue;
    use crate::{HostCall, HostFrame, HostOp};

    fn call() -> ToolCall {
        ToolCall {
            call_id: "call-1".into(),
            requires: NodeClass::Container,
            kind: CallKind::IterateStart,
            stream: Some("stream-1".into()),
            executor: "booth/a".into(),
            entry: "execute".into(),
            language: "induction".into(),
            encoding: Encoding::Acc,
            args: Payload::from_json(&serde_json::json!({"x": 1, "flag": true})),
            code: CodeRef {
                url: "http://box.d/abc".into(),
                sha256: "deadbeef".into(),
            },
        }
    }

    fn frames() -> Vec<Frame> {
        let mut frames = vec![
            Frame::Register {
                node_alias: "n1".into(),
                carriers: vec!["python".into(), "steel".into()],
                class: NodeClass::Host,
                machine: "serial".into(),
                acc_frames: FRAME_ACC_VERSION,
            },
            Frame::Registered,
            Frame::Refused {
                reason: "no".into(),
            },
            Frame::Call(call()),
            Frame::Call(ToolCall {
                stream: None,
                ..call()
            }),
            Frame::Result(ToolResult {
                call_id: "call-1".into(),
                outcome: Ok(Payload::from_json(&serde_json::json!({"done": true}))),
            }),
            Frame::Result(ToolResult {
                call_id: "call-2".into(),
                outcome: Err("boom".into()),
            }),
            Frame::Progress {
                call_id: "call-1".into(),
            },
            Frame::Interrupt {
                call_id: "call-1".into(),
            },
            Frame::Interrupted {
                call_id: "call-1".into(),
                landed: false,
            },
            Frame::MaterialRequest {
                call_id: "call-1".into(),
                kind: "git".into(),
                write: true,
            },
            Frame::Material {
                call_id: "call-1".into(),
                kind: "git".into(),
                base: "/root/t/kind".into(),
                credential: Some("a:b:c".into()),
                mode: "ro".into(),
            },
            Frame::Material {
                call_id: "call-1".into(),
                kind: "git".into(),
                base: "/root/t/kind".into(),
                credential: None,
                mode: "rw".into(),
            },
            Frame::MaterialFailed {
                call_id: "call-1".into(),
                kind: "git".into(),
                reason: "denied".into(),
            },
            Frame::Host(HostFrame::Call(HostCall {
                host_call_id: "h1".into(),
                call_id: "call-1".into(),
                op: HostOp::Invoke {
                    target_type: "booth".into(),
                    target_key: "a".into(),
                    handler: "run".into(),
                    args: Payload::from_json(&serde_json::json!({"n": 1})),
                },
            })),
            Frame::Host(HostFrame::Call(HostCall {
                host_call_id: "h2".into(),
                call_id: "call-1".into(),
                op: HostOp::Emit {
                    event: "tick".into(),
                    data: Payload::from_json(&serde_json::json!({"a": [1, 2, 3]})),
                },
            })),
            Frame::Host(HostFrame::Call(HostCall {
                host_call_id: "h3".into(),
                call_id: "call-1".into(),
                op: HostOp::TimerRegister {
                    at_ms: 1000,
                    tag: "wake".into(),
                    durable: true,
                },
            })),
            Frame::Host(HostFrame::Call(HostCall {
                host_call_id: "h4".into(),
                call_id: "call-1".into(),
                op: HostOp::Schema,
            })),
            Frame::Host(HostFrame::Result(HostResult {
                host_call_id: "h1".into(),
                outcome: Ok(Payload::from_json(&JsonValue::Null)),
            })),
            Frame::Host(HostFrame::Result(HostResult {
                host_call_id: "h2".into(),
                outcome: Err("nope".into()),
            })),
        ];
        frames.push(Frame::Host(HostFrame::Call(HostCall {
            host_call_id: "h5".into(),
            call_id: "call-1".into(),
            op: HostOp::StoreEmit {
                instruction: Payload::from_json(&serde_json::json!({"collection": "c", "op": "get"})),
            },
        })));
        frames.push(Frame::Host(HostFrame::Call(HostCall {
            host_call_id: "h6".into(),
            call_id: "call-1".into(),
            op: HostOp::Submit {
                job: Payload::from_json(&serde_json::json!({"id": "j1"})),
            },
        })));
        frames
    }

    #[test]
    fn every_frame_variant_round_trips_as_acc() {
        for frame in frames() {
            let bytes = encode_frame_acc(&frame).expect("encode acc frame");
            assert_eq!(bytes[0], acc::VERSION);
            let back = decode_frame_acc(&bytes).expect("decode acc frame");
            assert_eq!(
                serde_json::to_value(&back).expect("json"),
                serde_json::to_value(&frame).expect("json"),
                "round trip of {frame:?}"
            );
        }
    }

    #[test]
    fn payload_bytes_and_order_survive_the_acc_frame() {
        let payload = Payload(acc::Value::Map(vec![
            ("b".to_string(), acc::Value::Bytes(vec![0, 1, 2, 255])),
            ("a".to_string(), acc::Value::Int(7)),
        ]));
        let frame = Frame::Host(HostFrame::Call(HostCall {
            host_call_id: "h".into(),
            call_id: "c".into(),
            op: HostOp::Emit {
                event: "e".into(),
                data: payload.clone(),
            },
        }));
        let bytes = encode_frame_acc(&frame).expect("encode");
        let back = decode_frame_acc(&bytes).expect("decode");
        match back {
            Frame::Host(HostFrame::Call(HostCall {
                op: HostOp::Emit { data, .. },
                ..
            })) => {
                assert_eq!(data, payload);
                assert_eq!(data.encode().expect("acc"), payload.encode().expect("acc"));
            }
            other => panic!("wrong frame: {other:?}"),
        }
    }

    #[test]
    fn a_job_round_trips_as_an_acc_frame() {
        let job = Job {
            id: "job-1".into(),
            booth: "booth/a".into(),
            scope: Scope::Shared,
            ops: vec![Op {
                call: call(),
                needs: crate::job::Need {
                    store: true,
                    emit: false,
                    resource: true,
                    timer: false,
                },
                on_error: OnError::Retry { times: 2 },
            }],
            resources: vec![ResourceReq {
                name: "r".into(),
                kind: ResourceKind::Git {
                    url: "u".into(),
                    rev: "v".into(),
                },
                mode: Mode::Read,
            }],
            placement: Placement::Machine {
                machine: "m".into(),
            },
            attachments: vec![Attachment {
                name: "boothset".into(),
                media: "application/acc".into(),
                bytes: vec![1, 2, 3, 255],
            }],
        };
        let bytes = acc::encode_frame(&job).expect("encode job");
        let back: Job = acc::decode_frame(&bytes).expect("decode job");
        assert_eq!(
            serde_json::to_value(&back).expect("json"),
            serde_json::to_value(&job).expect("json")
        );
    }

    #[test]
    fn the_json_view_of_register_omits_an_absent_acc_offer() {
        let frame = Frame::Register {
            node_alias: "n".into(),
            carriers: vec![],
            class: NodeClass::Host,
            machine: String::new(),
            acc_frames: 0,
        };
        let json = serde_json::to_string(&frame).expect("json");
        assert!(!json.contains("acc_frames"), "{json}");
        let frame = Frame::Register {
            node_alias: "n".into(),
            carriers: vec![],
            class: NodeClass::Host,
            machine: String::new(),
            acc_frames: FRAME_ACC_VERSION,
        };
        let json = serde_json::to_string(&frame).expect("json");
        assert!(json.contains(&format!("\"acc_frames\":{FRAME_ACC_VERSION}")), "{json}");
    }
}
