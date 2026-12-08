//! One value on a hop (ADR-0009): CBOR, and JSON only where an edge asks for it.
//!
//! The wire already speaks CBOR — aura's realms frame in it (aura ADR-0031), and an induction link
//! declares its codec (`INDUCTION_ENCODING` = `json` | `cbor`). What was JSON is everything
//! *between* frames: a payload arrived as CBOR, was decoded into `serde_json::Value`, and was
//! spelled again on the way out — 4568 B of CBOR arriving as 6168 B, denser than what it became.
//!
//! This type is that seam closed: a relayed payload is re-encoded from a value, so its bytes keep
//! their length, and JSON is produced only by an explicit call an edge makes for a guest that asked
//! for it.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A value crossing a hop. `#[serde(transparent)]`, so a frame carries the value itself and not one
/// wrapper object per hop.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Payload(pub ciborium::value::Value);

/// The CBOR value a [`Payload`] is made of, re-exported so a crate that stores or routes payloads
/// can read them without taking its own `ciborium` dependency and risking a second version of the
/// type. It is the same type, on purpose: a payload IS a CBOR value (ADR-0009).
pub use ciborium::value::Value as PayloadValue;

/// Why a payload could not be spelled, and where it could not be spelled.
///
/// The path is part of the value on purpose: a payload that reaches a JSON-only guest with a byte
/// string in it must name the field, because the answer to "which one" is not in the error message
/// otherwise and the sender is a program, not a person reading a stack.
#[derive(Clone, Debug, PartialEq)]
pub struct PayloadError {
    pub path: String,
    pub why: String,
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            write!(f, "{}", self.why)
        } else {
            write!(f, "at {}: {}", self.path, self.why)
        }
    }
}

impl std::error::Error for PayloadError {}

impl Payload {
    /// The value a JSON edge hands over: a guest's answer, a tool call's arguments.
    ///
    /// Object order is the JSON library's, not the sender's — `serde_json`'s default map sorts. The
    /// CBOR path keeps the order it was given, which is the one that matters for byte stability.
    pub fn from_json(value: &serde_json::Value) -> Self {
        Payload(json_to_cbor(value))
    }

    /// The JSON spelling, for a guest whose link declared `json`, and for a log line.
    ///
    /// A byte string, a non-text key and a tag have no JSON spelling: they are refused by name
    /// rather than converted lossily, because a script that silently receives `[1,2,3]` where the
    /// sender wrote bytes will act on the wrong thing and nothing downstream will say so.
    pub fn to_json(&self) -> Result<serde_json::Value, PayloadError> {
        cbor_to_json(&self.0, String::new())
    }

    /// The text at a top-level field, when this payload is a map and that field is text.
    ///
    /// Routing asks exactly this question (an instance key is a string), so it is the one accessor
    /// a router needs — and it does not spell the payload to answer it.
    pub fn get_str(&self, field: &str) -> Option<&str> {
        let ciborium::value::Value::Map(entries) = &self.0 else {
            return None;
        };
        for (key, value) in entries {
            if let (ciborium::value::Value::Text(name), ciborium::value::Value::Text(text)) =
                (key, value)
            {
                if name == field {
                    return Some(text);
                }
            }
        }
        None
    }

    /// The value at a top-level field, for the one caller that must hand it to an index probe.
    ///
    /// A probe is a key: it is a scalar, it is small, and the index has no concept of a payload. The
    /// spelling is refused (rather than lossy) when the field holds something JSON cannot say, which
    /// for a probe means the route was declared against the wrong field.
    pub fn field_json(&self, field: &str) -> Option<serde_json::Value> {
        let ciborium::value::Value::Map(entries) = &self.0 else {
            return None;
        };
        for (key, value) in entries {
            if let ciborium::value::Value::Text(name) = key {
                if name == field {
                    return crate::Payload(value.clone()).to_json().ok();
                }
            }
        }
        None
    }

    /// Put a frame's opaque bytes back where they belong, as BYTES (ADR-0009).
    ///
    /// The inverse of the carrier's `$cbor` spelling: the path is absolute against the frame, and a
    /// caller hands the payload the path lives in, so each shorter suffix is tried — the first that
    /// resolves is the payload's base. `false` when nothing resolves: a shape that moved under the
    /// bytes is stated, never silently dropped.
    pub fn place_bytes(&mut self, path: &[String], bytes: Vec<u8>) -> bool {
        for skip in 0..path.len() {
            let Some(tail) = path.get(skip..) else {
                continue;
            };
            if place_in(&mut self.0, tail, &bytes) {
                return true;
            }
        }
        false
    }

    /// A DISPLAY spelling: bytes become base64, and the name says so.
    ///
    /// For a log line and a dead-event ring — a person reading. It is not a storage shape and not a
    /// hop, which is why it has its own name instead of being `to_json`.
    pub fn to_json_display(&self) -> serde_json::Value {
        fn walk(value: &ciborium::value::Value) -> serde_json::Value {
            use ciborium::value::Value;
            match value {
                Value::Bytes(bytes) => {
                    let spelled = base64(bytes);
                    serde_json::json!({ "$bytes": spelled })
                }
                Value::Array(items) => serde_json::Value::Array(items.iter().map(walk).collect()),
                Value::Map(entries) => {
                    let mut out = serde_json::Map::new();
                    for (key, item) in entries {
                        let name = match key {
                            Value::Text(name) => name.clone(),
                            other => format!("{other:?}"),
                        };
                        out.insert(name, walk(item));
                    }
                    serde_json::Value::Object(out)
                }
                other => match crate::Payload(other.clone()).to_json() {
                    Ok(plain) => plain,
                    Err(_) => serde_json::Value::Null,
                },
            }
        }
        walk(&self.0)
    }

    /// Into the bytes of a frame.
    pub fn encode(&self) -> Result<Vec<u8>, PayloadError> {
        let mut out = Vec::new();
        ciborium::ser::into_writer(self, &mut out).map_err(|err| PayloadError {
            path: String::new(),
            why: format!("payload did not encode: {err}"),
        })?;
        Ok(out)
    }

    /// Out of the bytes of a frame.
    pub fn decode(bytes: &[u8]) -> Result<Self, PayloadError> {
        ciborium::de::from_reader(bytes).map_err(|err| PayloadError {
            path: String::new(),
            why: format!("payload did not decode: {err}"),
        })
    }
}

impl From<&Payload> for Payload {
    fn from(value: &Payload) -> Self {
        value.clone()
    }
}

impl From<serde_json::Value> for Payload {
    fn from(value: serde_json::Value) -> Self {
        Payload::from_json(&value)
    }
}

impl From<&serde_json::Value> for Payload {
    fn from(value: &serde_json::Value) -> Self {
        Payload::from_json(value)
    }
}

fn json_to_cbor(value: &serde_json::Value) -> ciborium::value::Value {
    use ciborium::value::Value;
    match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(flag) => Value::Bool(*flag),
        serde_json::Value::Number(number) => {
            if let Some(whole) = number.as_u64() {
                Value::Integer(whole.into())
            } else if let Some(whole) = number.as_i64() {
                Value::Integer(whole.into())
            } else {
                Value::Float(number.as_f64().unwrap_or(f64::NAN))
            }
        }
        serde_json::Value::String(text) => Value::Text(text.clone()),
        serde_json::Value::Array(items) => {
            Value::Array(items.iter().map(json_to_cbor).collect())
        }
        serde_json::Value::Object(fields) => Value::Map(
            fields
                .iter()
                .map(|(key, item)| (Value::Text(key.clone()), json_to_cbor(item)))
                .collect(),
        ),
    }
}

fn cbor_to_json(value: &ciborium::value::Value, path: String) -> Result<serde_json::Value, PayloadError> {
    use ciborium::value::Value;
    let at = |field: &str| {
        if path.is_empty() {
            field.to_string()
        } else {
            format!("{path}.{field}")
        }
    };
    match value {
        Value::Null => Ok(serde_json::Value::Null),
        Value::Bool(flag) => Ok(serde_json::Value::Bool(*flag)),
        Value::Integer(whole) => {
            let as_i128 = i128::from(*whole);
            if let Ok(small) = i64::try_from(as_i128) {
                Ok(serde_json::Value::from(small))
            } else if let Ok(small) = u64::try_from(as_i128) {
                Ok(serde_json::Value::from(small))
            } else {
                Err(PayloadError {
                    path,
                    why: format!("integer {as_i128} does not fit JSON"),
                })
            }
        }
        Value::Float(number) => serde_json::Number::from_f64(*number)
            .map(serde_json::Value::Number)
            .ok_or(PayloadError {
                path,
                why: format!("float {number} has no JSON spelling"),
            }),
        Value::Text(text) => Ok(serde_json::Value::String(text.clone())),
        Value::Bytes(_) => Err(PayloadError {
            path,
            why: "a byte string has no JSON spelling".to_string(),
        }),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                out.push(cbor_to_json(item, at(&index.to_string()))?);
            }
            Ok(serde_json::Value::Array(out))
        }
        Value::Map(entries) => {
            let mut out = serde_json::Map::new();
            for (key, item) in entries {
                let Value::Text(field) = key else {
                    return Err(PayloadError {
                        path,
                        why: "a key that is not text has no JSON spelling".to_string(),
                    });
                };
                out.insert(field.clone(), cbor_to_json(item, at(field))?);
            }
            Ok(serde_json::Value::Object(out))
        }
        Value::Tag(tag, _) => Err(PayloadError {
            path,
            why: format!("tag {tag} has no JSON spelling"),
        }),
        other => Err(PayloadError {
            path,
            why: format!("{other:?} has no JSON spelling"),
        }),
    }
}

/// base64 (standard alphabet, padded) — the display spelling of bytes, nothing more.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { ALPHABET[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHABET[n as usize & 63] as char } else { '=' });
    }
    out
}

fn place_in(value: &mut ciborium::value::Value, path: &[String], bytes: &[u8]) -> bool {
    use ciborium::value::Value;
    let Some((head, rest)) = path.split_first() else {
        return false;
    };
    let Value::Map(entries) = value else {
        return false;
    };
    for (key, item) in entries.iter_mut() {
        if let Value::Text(name) = key {
            if name != head {
                continue;
            }
            if rest.is_empty() {
                *item = Value::Bytes(bytes.to_vec());
                return true;
            }
            return place_in(item, rest, bytes);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    // A test asserts by panicking with a message; `expect_used = "deny"` is about product code.
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use ciborium::value::Value;

    #[test]
    fn a_relayed_payload_keeps_its_bytes() {
        // The seam ADR-0004 measured: a payload with bytes in it, relayed.
        let arrived = Value::Map(vec![
            (
                Value::Text("code".to_string()),
                Value::Text("x".repeat(512)),
            ),
            (Value::Text("ok".to_string()), Value::Bool(true)),
        ]);
        let bytes = Payload(arrived).encode().expect("encode");
        let relayed = Payload::decode(&bytes).expect("decode");
        let again = relayed.encode().expect("encode again");
        assert_eq!(bytes, again, "a relay must not re-spell the payload");

        // The same document spelled as JSON is larger than the CBOR it arrived as — which is the
        // reason this type exists, not a side note.
        let as_json = relayed.to_json().expect("json");
        let json_bytes = serde_json::to_vec(&as_json).expect("json bytes");
        // The witness, printed so a run carries the number rather than a claim about it.
        println!(
            "witness: {} B cbor -> {} B json ({} B re-spelled)",
            bytes.len(),
            json_bytes.len(),
            json_bytes.len() as i64 - bytes.len() as i64
        );
        assert!(
            bytes.len() < json_bytes.len(),
            "cbor {} vs json {}",
            bytes.len(),
            json_bytes.len()
        );
    }

    #[test]
    fn a_plain_document_survives_the_json_edge() {
        let document = serde_json::json!({
            "asks": [{ "fields": ["branch"], "step": "ask" }],
            "ok": true,
            "run_id": 42,
        });
        let payload = Payload::from_json(&document);
        assert_eq!(payload.to_json().expect("json"), document);
    }

    #[test]
    fn a_byte_string_is_refused_by_name_and_by_path() {
        let value = Value::Map(vec![(
            Value::Text("code".to_string()),
            Value::Bytes(vec![1, 2, 3]),
        )]);
        let refused = Payload(value).to_json().expect_err("no json spelling");
        assert_eq!(refused.path, "code");
        assert!(refused.why.contains("byte string"), "{refused}");
    }

    #[test]
    fn map_order_survives_encoding() {
        let ordered = Value::Map(vec![
            (Value::Text("b".to_string()), Value::Integer(1.into())),
            (Value::Text("a".to_string()), Value::Integer(2.into())),
        ]);
        let bytes = Payload(ordered.clone()).encode().expect("encode");
        let back = Payload::decode(&bytes).expect("decode");
        assert_eq!(back.0, ordered);
    }
}
