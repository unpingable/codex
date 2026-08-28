//! Canonical JSON tests: key ordering, escaping, and digest stability.

use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[test]
fn object_keys_sort_recursively_with_compact_separators() {
    let value = json!({
        "z": 1,
        "a": {"d": [true, null], "b": "x"},
        "m": [{"y": 2, "c": 3}],
    });
    assert_eq!(
        canonical_json(&value),
        r#"{"a":{"b":"x","d":[true,null]},"m":[{"c":3,"y":2}],"z":1}"#
    );
}

#[test]
fn string_escaping_matches_serde_json() {
    let value = json!("quote\" backslash\\ newline\n tab\t bell\u{07} snowman ☃");
    assert_eq!(
        canonical_json(&value),
        serde_json::to_string(&value).unwrap()
    );
}

#[test]
fn integer_and_float_numbers_serialize_compactly() {
    let value = json!({"i": -3, "u": 42u64, "f": 0.5});
    assert_eq!(canonical_json(&value), r#"{"f":0.5,"i":-3,"u":42}"#);
}

#[test]
fn sha256_digest_matches_independent_hex_computation() {
    // echo -n 'abc' | sha256sum
    assert_eq!(
        sha256_digest(b"abc"),
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}
