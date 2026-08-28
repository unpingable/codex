//! Canonical JSON serialization and SHA-256 digests.
//!
//! [`canonical_json`] is the shared byte construction behind receipt and
//! action digests in the review/authorization stack: object keys sorted
//! recursively, compact separators, UTF-8 output. String escaping matches
//! serde_json exactly (the two structural characters and control characters
//! below U+0020 are escaped; everything else passes through as UTF-8).
//!
//! Floats — reachable only inside MCP arguments or permission-profile
//! values — serialize through serde_json's shortest-roundtrip form. Digest
//! stability is therefore required only within one deployment and process,
//! not across implementations. Struct-typed fields serialize
//! deterministically in serde field order.

use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;

/// Serializes `value` as canonical JSON: recursively sorted object keys and
/// compact separators.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_value(value, &mut out);
    out
}

/// SHA-256 of `bytes` in the canonical `sha256:<64 lowercase hex>` form.
pub fn sha256_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity("sha256:".len() + 64);
    out.push_str("sha256:");
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn write_value(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => write_json_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_string(key, out);
                out.push(':');
                if let Some(item) = map.get(*key) {
                    write_value(item, out);
                }
            }
            out.push('}');
        }
    }
}

/// Writes `text` as a JSON string literal with serde_json's exact escaping.
fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            character if (character as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => out.push(character),
        }
    }
    out.push('"');
}

#[cfg(test)]
#[path = "canonical_tests.rs"]
mod tests;
