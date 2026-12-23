//! One value on a hop (ADR-0011): an acc value, encoded with acc's variant layer.
//!
//! ADR-0009 closed the JSON re-spelling between frames by making the payload a binary value;
//! ADR-0011 settled WHICH value: `acc::Value`, the native tree acc's variant layer encodes and
//! okm's stored documents already speak. One value model on the hops, in the store and under a
//! declared schema; JSON is an edge projection the carrier or the client asks for.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Number, Value as JsonValue};

/// A value crossing a hop. ADR-0011: an acc value (Null/Bool/Int/Uint/Float/Str/Bytes/List/Map,
/// insertion-ordered, string keys).
#[derive(Clone, Debug, PartialEq)]
pub struct Payload(pub acc::Value);

/// The acc value a [`Payload`] is made of, re-exported so a crate that stores or routes payloads
/// can read and build them without taking its own `acc` dependency.
pub use acc::Value as PayloadValue;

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
    /// A number that fits i64 becomes `Int` (the mapping the CBOR payload already produced on the
    /// storage path), otherwise a u64 `Uint`, otherwise `Float`. Object order is the JSON library's,
    /// not the sender's; the acc path keeps the order it was given.
    pub fn from_json(value: &JsonValue) -> Self {
        Payload(json_to_value(value))
    }

    /// The JSON spelling, for a guest whose link declared `json`, and for a log line.
    ///
    /// A byte string and a non-finite float have no JSON spelling: they are refused by name and
    /// path rather than converted lossily, because a script that silently receives `[1,2,3]` where
    /// the sender wrote bytes will act on the wrong thing and nothing downstream will say so.
    pub fn to_json(&self) -> Result<JsonValue, PayloadError> {
        value_to_json(&self.0, String::new())
    }

    /// The text at a top-level field, when this payload is a map and that field is text.
    ///
    /// Routing asks exactly this question (an instance key is a string), so it is the one accessor
    /// a router needs — and it does not spell the payload to answer it.
    pub fn get_str(&self, field: &str) -> Option<&str> {
        let acc::Value::Map(entries) = &self.0 else {
            return None;
        };
        for (name, value) in entries {
            if name == field {
                if let acc::Value::Str(text) = value {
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
    pub fn field_json(&self, field: &str) -> Option<JsonValue> {
        let acc::Value::Map(entries) = &self.0 else {
            return None;
        };
        for (name, value) in entries {
            if name == field {
                return Payload(value.clone()).to_json().ok();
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
    pub fn to_json_display(&self) -> JsonValue {
        fn walk(value: &acc::Value) -> JsonValue {
            match value {
                acc::Value::Null => JsonValue::Null,
                acc::Value::Bool(flag) => JsonValue::Bool(*flag),
                acc::Value::Int(whole) => JsonValue::from(*whole),
                acc::Value::Uint(whole) => JsonValue::from(*whole),
                acc::Value::Float(number) => Number::from_f64(*number)
                    .map(JsonValue::Number)
                    .unwrap_or(JsonValue::Null),
                acc::Value::Str(text) => JsonValue::String(text.clone()),
                acc::Value::Bytes(bytes) => serde_json::json!({ "$bytes": base64(bytes) }),
                acc::Value::List(items) => JsonValue::Array(items.iter().map(walk).collect()),
                acc::Value::Map(entries) => {
                    let mut out = Map::new();
                    for (name, item) in entries {
                        out.insert(name.clone(), walk(item));
                    }
                    JsonValue::Object(out)
                }
            }
        }
        walk(&self.0)
    }

    /// Into the bytes of a hop: one unframed acc variant value (ADR-0011).
    pub fn encode(&self) -> Result<Vec<u8>, PayloadError> {
        acc::encode_value_with_spec(&acc::Spec::Variant, &self.0, None).map_err(|err| PayloadError {
            path: String::new(),
            why: format!("payload did not encode: {err}"),
        })
    }

    /// Out of the bytes of a hop.
    pub fn decode(bytes: &[u8]) -> Result<Self, PayloadError> {
        acc::decode_value_with_spec(&acc::Spec::Variant, bytes, None)
            .map(Payload)
            .map_err(|err| PayloadError {
                path: String::new(),
                why: format!("payload did not decode: {err}"),
            })
    }
}

/// JSON text frame spelling (ADR-0011 §4): the strict JSON projection. A payload with a byte
/// string has no JSON spelling and fails the frame rather than crossing lossily.
///
/// Both directions walk the acc value directly: no intermediate `serde_json::Value` tree, and a
/// large args/outcome object is copied zero times on its way to the serializer or out of the
/// deserializer. The rules are the ones `to_json` states: bytes refused by path, non-finite floats
/// refused, duplicate names refused.
struct PathValue<'a> {
    value: &'a acc::Value,
    path: String,
}

impl Serialize for PathValue<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_value(self.value, &self.path, serializer)
    }
}

fn ser_error<S: Serializer>(path: &str, why: String) -> S::Error {
    serde::ser::Error::custom(PayloadError {
        path: path.to_string(),
        why,
    })
}

fn serialize_value<S: Serializer>(
    value: &acc::Value,
    path: &str,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::{SerializeMap, SerializeSeq};

    let at = |field: &str| {
        if path.is_empty() {
            field.to_string()
        } else {
            format!("{path}.{field}")
        }
    };
    match value {
        acc::Value::Null => serializer.serialize_unit(),
        acc::Value::Bool(flag) => serializer.serialize_bool(*flag),
        acc::Value::Int(whole) => serializer.serialize_i64(*whole),
        acc::Value::Uint(whole) => serializer.serialize_u64(*whole),
        acc::Value::Float(number) => {
            if !number.is_finite() {
                return Err(ser_error::<S>(
                    path,
                    format!("float {number} has no JSON spelling"),
                ));
            }
            serializer.serialize_f64(*number)
        }
        acc::Value::Str(text) => serializer.serialize_str(text),
        acc::Value::Bytes(_) => Err(ser_error::<S>(
            path,
            "a byte string has no JSON spelling".to_string(),
        )),
        acc::Value::List(items) => {
            let mut seq = serializer.serialize_seq(Some(items.len()))?;
            for (index, item) in items.iter().enumerate() {
                seq.serialize_element(&PathValue {
                    value: item,
                    path: at(&index.to_string()),
                })?;
            }
            seq.end()
        }
        acc::Value::Map(entries) => {
            let mut seen = std::collections::HashSet::with_capacity(entries.len());
            for (field, _) in entries {
                if !seen.insert(field.as_str()) {
                    return Err(ser_error::<S>(
                        &at(field),
                        format!("duplicate field {field:?}"),
                    ));
                }
            }
            let mut map = serializer.serialize_map(Some(entries.len()))?;
            for (field, item) in entries {
                map.serialize_entry(
                    field,
                    &PathValue {
                        value: item,
                        path: at(field),
                    },
                )?;
            }
            map.end()
        }
    }
}

impl Serialize for Payload {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_value(&self.0, "", serializer)
    }
}

impl<'de> Deserialize<'de> for Payload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{MapAccess, SeqAccess, Visitor};

        struct PayloadVisitor;

        impl<'de> Visitor<'de> for PayloadVisitor {
            type Value = Payload;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON value")
            }

            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                Ok(Payload(acc::Value::Bool(v)))
            }

            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(Payload(acc::Value::Int(v)))
            }

            fn visit_i128<E: serde::de::Error>(self, v: i128) -> Result<Self::Value, E> {
                match i64::try_from(v) {
                    Ok(whole) => Ok(Payload(acc::Value::Int(whole))),
                    Err(_) => Err(E::custom(format!(
                        "integer {v} is out of range for a payload"
                    ))),
                }
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                // The same mapping `from_json` states: what fits i64 becomes Int, else Uint.
                match i64::try_from(v) {
                    Ok(whole) => Ok(Payload(acc::Value::Int(whole))),
                    Err(_) => Ok(Payload(acc::Value::Uint(v))),
                }
            }

            fn visit_u128<E: serde::de::Error>(self, v: u128) -> Result<Self::Value, E> {
                match u64::try_from(v) {
                    Ok(whole) => self.visit_u64(whole),
                    Err(_) => Err(E::custom(format!(
                        "integer {v} is out of range for a payload"
                    ))),
                }
            }

            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                if !v.is_finite() {
                    return Err(E::custom(format!(
                        "float {v} has no JSON spelling"
                    )));
                }
                Ok(Payload(acc::Value::Float(v)))
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Payload(acc::Value::Str(v.to_owned())))
            }

            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(Payload(acc::Value::Str(v)))
            }

            fn visit_bytes<E: serde::de::Error>(self, _v: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom("a byte string has no JSON spelling"))
            }

            fn visit_byte_buf<E: serde::de::Error>(self, _v: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom("a byte string has no JSON spelling"))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(Payload(acc::Value::Null))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(Payload(acc::Value::Null))
            }

            fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
                Payload::deserialize(d)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(item) = seq.next_element::<Payload>()? {
                    items.push(item.0);
                }
                Ok(Payload(acc::Value::List(items)))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries: Vec<(String, acc::Value)> =
                    Vec::with_capacity(map.size_hint().unwrap_or(0));
                while let Some((name, item)) = map.next_entry::<String, Payload>()? {
                    if entries.iter().any(|(seen, _)| seen == &name) {
                        return Err(serde::de::Error::custom(format!(
                            "duplicate field {name:?}"
                        )));
                    }
                    entries.push((name, item.0));
                }
                Ok(Payload(acc::Value::Map(entries)))
            }
        }

        deserializer
            .deserialize_any(PayloadVisitor)
            .map(|payload| payload)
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

fn json_to_value(value: &JsonValue) -> acc::Value {
    match value {
        JsonValue::Null => acc::Value::Null,
        JsonValue::Bool(flag) => acc::Value::Bool(*flag),
        JsonValue::Number(number) => {
            if let Some(whole) = number.as_i64() {
                acc::Value::Int(whole)
            } else if let Some(whole) = number.as_u64() {
                acc::Value::Uint(whole)
            } else {
                acc::Value::Float(number.as_f64().unwrap_or(0.0))
            }
        }
        JsonValue::String(text) => acc::Value::Str(text.clone()),
        JsonValue::Array(items) => acc::Value::List(items.iter().map(json_to_value).collect()),
        JsonValue::Object(fields) => acc::Value::Map(
            fields
                .iter()
                .map(|(key, item)| (key.clone(), json_to_value(item)))
                .collect(),
        ),
    }
}

fn value_to_json(value: &acc::Value, path: String) -> Result<JsonValue, PayloadError> {
    let at = |field: &str| {
        if path.is_empty() {
            field.to_string()
        } else {
            format!("{path}.{field}")
        }
    };
    match value {
        acc::Value::Null => Ok(JsonValue::Null),
        acc::Value::Bool(flag) => Ok(JsonValue::Bool(*flag)),
        acc::Value::Int(whole) => Ok(JsonValue::from(*whole)),
        acc::Value::Uint(whole) => Ok(JsonValue::from(*whole)),
        acc::Value::Float(number) => serde_json::Number::from_f64(*number)
            .map(JsonValue::Number)
            .ok_or(PayloadError {
                path,
                why: format!("float {number} has no JSON spelling"),
            }),
        acc::Value::Str(text) => Ok(JsonValue::String(text.clone())),
        acc::Value::Bytes(_) => Err(PayloadError {
            path,
            why: "a byte string has no JSON spelling".to_string(),
        }),
        acc::Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                out.push(value_to_json(item, at(&index.to_string()))?);
            }
            Ok(JsonValue::Array(out))
        }
        acc::Value::Map(entries) => {
            let mut out = Map::new();
            for (field, item) in entries {
                if out.contains_key(field) {
                    return Err(PayloadError {
                        path: at(field),
                        why: format!("duplicate field {field:?}"),
                    });
                }
                out.insert(field.clone(), value_to_json(item, at(field))?);
            }
            Ok(JsonValue::Object(out))
        }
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

fn place_in(value: &mut acc::Value, path: &[String], bytes: &[u8]) -> bool {
    let Some((head, rest)) = path.split_first() else {
        return false;
    };
    let acc::Value::Map(entries) = value else {
        return false;
    };
    for (name, item) in entries.iter_mut() {
        if name != head {
            continue;
        }
        if rest.is_empty() {
            *item = acc::Value::Bytes(bytes.to_vec());
            return true;
        }
        return place_in(item, rest, bytes);
    }
    false
}

#[cfg(test)]
mod tests {
    // A test asserts by panicking with a message; `expect_used = "deny"` is about product code.
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_relayed_payload_keeps_its_bytes() {
        // The seam ADR-0004 measured: a payload with bytes in it, relayed.
        let arrived = acc::Value::Map(vec![
            ("code".to_string(), acc::Value::Str("x".repeat(512))),
            ("ok".to_string(), acc::Value::Bool(true)),
        ]);
        let bytes = Payload(arrived).encode().expect("encode");
        let relayed = Payload::decode(&bytes).expect("decode");
        let again = relayed.encode().expect("encode again");
        assert_eq!(bytes, again, "a relay must not re-spell the payload");

        // The same document spelled as JSON is larger than the acc value it arrived as — which is
        // the reason this type exists, not a side note.
        let as_json = relayed.to_json().expect("json");
        let json_bytes = serde_json::to_vec(&as_json).expect("json bytes");
        // The witness, printed so a run carries the number rather than a claim about it.
        println!(
            "witness: {} B acc -> {} B json ({} B re-spelled)",
            bytes.len(),
            json_bytes.len(),
            json_bytes.len() as i64 - bytes.len() as i64
        );
        assert!(
            bytes.len() < json_bytes.len(),
            "acc {} vs json {}",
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
        let value = acc::Value::Map(vec![(
            "code".to_string(),
            acc::Value::Bytes(vec![1, 2, 3]),
        )]);
        let refused = Payload(value).to_json().expect_err("no json spelling");
        assert_eq!(refused.path, "code");
        assert!(refused.why.contains("byte string"), "{refused}");
    }

    #[test]
    fn bytes_survive_a_round_trip_as_bytes() {
        let value = acc::Value::Map(vec![
            ("blob".to_string(), acc::Value::Bytes(vec![0, 1, 2, 255])),
            ("note".to_string(), acc::Value::Str("beside it".to_string())),
        ]);
        let bytes = Payload(value.clone()).encode().expect("encode");
        let back = Payload::decode(&bytes).expect("decode");
        assert_eq!(back.0, value);
        assert_eq!(back.encode().expect("again"), bytes);
    }

    #[test]
    fn map_order_survives_encoding() {
        let ordered = acc::Value::Map(vec![
            ("b".to_string(), acc::Value::Int(1)),
            ("a".to_string(), acc::Value::Int(2)),
        ]);
        let bytes = Payload(ordered.clone()).encode().expect("encode");
        let back = Payload::decode(&bytes).expect("decode");
        assert_eq!(back.0, ordered);
    }

    #[test]
    fn a_non_finite_float_is_refused_at_encode() {
        let value = Payload(acc::Value::List(vec![acc::Value::Float(f64::NAN)]));
        assert!(value.encode().is_err(), "a NaN has no acc variant form");
    }

    #[test]
    fn a_duplicate_map_key_is_refused_at_encode() {
        let value = Payload(acc::Value::Map(vec![
            ("a".to_string(), acc::Value::Int(1)),
            ("a".to_string(), acc::Value::Int(2)),
        ]));
        assert!(value.encode().is_err(), "a duplicate key has no variant form");
    }

    #[test]
    fn the_json_text_frame_spelling_refuses_bytes() {
        let value = Payload(acc::Value::Map(vec![(
            "blob".to_string(),
            acc::Value::Bytes(vec![1]),
        )]));
        assert!(serde_json::to_string(&value).is_err());
    }
}
