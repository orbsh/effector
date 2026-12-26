//! ADR-0035 `exec` fixture — the bare cgi shape: NO protocol. Read the
//! whole stdin as one request value (`{"handler":..., "args":...}`),
//! dispatch, print one result value, exit. Nothing survives the call —
//! that is the definition, not a limitation (the php-fpm lineage; the
//! SKILL shape; the bare cgi form any language runs without a loop).
//! The codec follows `INDUCTION_ENCODING` (ADR-0037 §2 dual-protocol): json
//! (default) or acc — one value in, one value out either way;
//! the request SHAPE is protocol-free under both.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]

use serde_json::Value;

fn dispatch(req: &Value) -> Value {
    let handler = req.get("handler").and_then(|v| v.as_str()).unwrap_or("");
    let args = req.get("args").cloned().unwrap_or(Value::Null);
    match handler {
        // Echo the args — the invoke shape, no loop involved.
        "echo" => serde_json::json!({ "echoed": args }),
        // A guard counter would be meaningless across calls (the process
        // died); within ONE call it just counts — included to make the
        // statelessness observable, not assumed.
        "count" => {
            let total = args.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
            serde_json::json!({ "counted": total })
        }
        other => serde_json::json!({ "error": format!("one-shot: no handler '{other}'") }),
    }
}

fn main() {
    let mut input = Vec::new();
    if std::io::Read::read_to_end(&mut std::io::stdin(), &mut input).is_err() {
        return;
    }
    let encoding = induction_protocol::Encoding::from_env();
    let result = match encoding {
        induction_protocol::Encoding::Acc => {
            match induction_protocol::decode_acc_value(input.as_slice()) {
                Ok((mut req, bytes)) => {
                    if let Some(bytes) = bytes {
                        if !bytes.embed(&mut req) {
                            serde_json::json!({ "error": "one-shot: acc bytes outside a resolvable field" })
                        } else {
                            dispatch(&req)
                        }
                    } else {
                        dispatch(&req)
                    }
                }
                Err(_) => {
                    serde_json::json!({ "error": "one-shot: stdin is not one acc document" })
                }
            }
        }
        induction_protocol::Encoding::Json => {
            let text = String::from_utf8_lossy(&input);
            match serde_json::from_str::<Value>(text.trim()) {
                Ok(req) => dispatch(&req),
                Err(_) => {
                    println!("{{\"error\": \"one-shot: stdin is not one JSON document\"}}");
                    return;
                }
            }
        }
    };
    match encoding {
        induction_protocol::Encoding::Acc => {
            use std::io::Write;
            let bytes = induction_protocol::encode_acc_value(&result).expect("acc encode");
            let mut out = std::io::stdout();
            out.write_all(&bytes).expect("acc write");
            out.flush().ok();
        }
        induction_protocol::Encoding::Json => println!("{result}"),
    }
}
