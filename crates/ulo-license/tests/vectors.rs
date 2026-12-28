//! Keys made by `scripts/license-keys.mjs`, the tool the website uses, are
//! accepted by the app. The private key behind them was thrown away.

use serde_json::Value;
use ulo_license::{License, Verifier};

#[test]
fn keys_made_by_the_website_tool_are_accepted() {
    let vectors: Value =
        serde_json::from_str(include_str!("vectors.json")).expect("vectors are JSON");
    let public_key = vectors["publicKey"].as_str().expect("public key");
    let verifier = Verifier::from_text(public_key).expect("a usable public key");

    let keys = vectors["keys"].as_array().expect("keys");
    assert!(!keys.is_empty());
    for entry in keys {
        let number = entry["number"].as_str().expect("number").replace('-', "");
        let expected = License {
            number: u64::from_str_radix(&number, 16).expect("hexadecimal"),
            devices: entry["devices"].as_u64().expect("devices") as u8,
            issued_at: entry["issuedAt"].as_u64().expect("issuedAt") as u32,
        };
        assert_eq!(
            verifier.verify(entry["key"].as_str().expect("key")),
            Ok(expected)
        );
        assert_eq!(entry["number"], expected.number_text());
    }
}
