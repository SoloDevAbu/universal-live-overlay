//! License keys that are checked without going online.
//!
//! A key is a short record signed with Ed25519. The seller holds the private
//! key and signs one record per purchase; the app holds only the public key
//! and can tell a genuine record from any other. Nothing about the customer
//! is in a key, only a number that names the purchase.
//!
//! # Format
//!
//! `ULO1-` and then the 16 bytes of the record and the 64 bytes of the
//! signature, in Crockford's base32 (no I, L, O or U, so nothing looks
//! alike), in groups of eight. When a key is read, case, spaces, line breaks
//! and hyphens do not matter, and I, L and O are taken for 1, 1 and 0.
//!
//! | Bytes | Content |
//! |---|---|
//! | 0 | Version of the record, 1 |
//! | 1 | Product, 1 for Universal Live Overlay |
//! | 2 | Edition, 1 for Pro |
//! | 3 | Number of devices the purchase covers |
//! | 4 to 11 | Purchase number, big-endian |
//! | 12 to 15 | Unix time of issue in seconds, big-endian |
//!
//! What is signed is [`CONTEXT`] followed by the record, so a signature made
//! with the same key for any other purpose is never a license.
//!
//! `scripts/license-keys.mjs` makes keys in the same format for the website.
//! `tests/vectors.json` holds keys made by it, which both sides must accept.

use std::sync::LazyLock;

use data_encoding::{Encoding, HEXLOWER_PERMISSIVE, Specification};
use ed25519_dalek::{Signature, Signer};
pub use ed25519_dalek::{SigningKey, VerifyingKey};

/// Put before the record when it is signed.
pub const CONTEXT: &[u8] = b"universal-live-overlay license v1\0";

const PREFIX: &str = "ULO1";
const VERSION: u8 = 1;
const PRODUCT: u8 = 1;
const EDITION_PRO: u8 = 1;

const RECORD_LEN: usize = 16;
const KEY_LEN: usize = RECORD_LEN + Signature::BYTE_SIZE;
const GROUP: usize = 8;
/// Longest text looked at. A key is about 150 characters; whatever is much
/// longer is something else that was pasted by mistake.
const MAX_TEXT_LEN: usize = 1024;

/// The keys built into the app.
const TRUSTED_KEYS: &str = include_str!("../trusted-keys.txt");

static BASE32: LazyLock<Encoding> = LazyLock::new(|| {
    let mut spec = Specification::new();
    spec.symbols.push_str("0123456789ABCDEFGHJKMNPQRSTVWXYZ");
    spec.translate.from.push_str("ILO");
    spec.translate.to.push_str("110");
    spec.encoding().expect("the alphabet is valid")
});

/// What a genuine key says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct License {
    /// Names the purchase in the seller's records.
    pub number: u64,
    /// How many devices the purchase covers.
    pub devices: u8,
    /// Unix time in seconds at which the key was made.
    pub issued_at: u32,
}

/// Why a text is not accepted as a license key. The messages are shown to
/// the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LicenseError {
    #[error("This is not a complete license key. Copy all of it, from ULO1 to the last character.")]
    Malformed,
    #[error("This license key is not valid. Copy it again from where you received it.")]
    NotGenuine,
    #[error("This license key is for another product.")]
    OtherProduct,
    #[error("This license key needs a newer version of the app.")]
    NeedsNewerApp,
    #[error("This version of the app cannot check license keys.")]
    NoTrustedKeys,
}

impl License {
    /// The purchase number as people read it: four groups of four
    /// hexadecimal digits.
    pub fn number_text(&self) -> String {
        let digits = format!("{:016X}", self.number);
        [&digits[..4], &digits[4..8], &digits[8..12], &digits[12..]].join("-")
    }

    fn record(&self) -> [u8; RECORD_LEN] {
        let mut record = [0; RECORD_LEN];
        record[..4].copy_from_slice(&[VERSION, PRODUCT, EDITION_PRO, self.devices]);
        record[4..12].copy_from_slice(&self.number.to_be_bytes());
        record[12..].copy_from_slice(&self.issued_at.to_be_bytes());
        record
    }

    /// The license key for this license. The app never does this; tests do,
    /// with a key of their own.
    pub fn sign(&self, key: &SigningKey) -> String {
        sign_record(self.record(), key)
    }
}

fn signed_message(record: &[u8]) -> Vec<u8> {
    [CONTEXT, record].concat()
}

fn sign_record(record: [u8; RECORD_LEN], key: &SigningKey) -> String {
    let signature = key.sign(&signed_message(&record));
    let text = BASE32.encode(&[&record[..], &signature.to_bytes()].concat());
    let mut key = String::from(PREFIX);
    for (index, symbol) in text.chars().enumerate() {
        if index % GROUP == 0 {
            key.push('-');
        }
        key.push(symbol);
    }
    key
}

/// Decides whether a license key is genuine.
#[derive(Debug, Clone, Default)]
pub struct Verifier {
    trusted: Vec<VerifyingKey>,
}

impl Verifier {
    pub fn new(trusted: Vec<VerifyingKey>) -> Self {
        Self { trusted }
    }

    /// The verifier for the keys built into the app.
    pub fn built_in() -> Self {
        Self::from_text(TRUSTED_KEYS).unwrap_or_default()
    }

    /// Reads public keys as `trusted-keys.txt` holds them. `None` when a
    /// line is neither a key, a comment nor empty.
    pub fn from_text(text: &str) -> Option<Self> {
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                let bytes = HEXLOWER_PERMISSIVE.decode(line.as_bytes()).ok()?;
                let key = VerifyingKey::from_bytes(&bytes.try_into().ok()?).ok()?;
                (!key.is_weak()).then_some(key)
            })
            .collect::<Option<Vec<_>>>()
            .map(Self::new)
    }

    /// Whether any key could be accepted at all.
    pub fn can_verify(&self) -> bool {
        !self.trusted.is_empty()
    }

    /// Reads a license key the user entered.
    pub fn verify(&self, text: &str) -> Result<License, LicenseError> {
        if !self.can_verify() {
            return Err(LicenseError::NoTrustedKeys);
        }
        let bytes = decode(text)?;
        let (record, signature) = bytes.split_at(RECORD_LEN);
        let signature = Signature::from_slice(signature).map_err(|_| LicenseError::Malformed)?;
        let message = signed_message(record);
        if !self
            .trusted
            .iter()
            .any(|key| key.verify_strict(&message, &signature).is_ok())
        {
            return Err(LicenseError::NotGenuine);
        }

        // Only now is anything in the record worth believing.
        let &[version, product, edition, devices, ref rest @ ..] = record else {
            return Err(LicenseError::Malformed);
        };
        if version != VERSION {
            return Err(LicenseError::NeedsNewerApp);
        }
        if product != PRODUCT {
            return Err(LicenseError::OtherProduct);
        }
        if edition != EDITION_PRO {
            return Err(LicenseError::NeedsNewerApp);
        }
        let (number, issued_at) = rest.split_at(8);
        Ok(License {
            number: u64::from_be_bytes(number.try_into().map_err(|_| LicenseError::Malformed)?),
            devices,
            issued_at: u32::from_be_bytes(
                issued_at.try_into().map_err(|_| LicenseError::Malformed)?,
            ),
        })
    }
}

/// The bytes of a key as it was typed or pasted.
fn decode(text: &str) -> Result<Vec<u8>, LicenseError> {
    if text.len() > MAX_TEXT_LEN {
        return Err(LicenseError::Malformed);
    }
    // Mail programs add spaces, line breaks and other kinds of hyphens.
    let symbols: String = text
        .chars()
        .filter(|symbol| symbol.is_alphanumeric())
        .map(|symbol| symbol.to_ascii_uppercase())
        .collect();
    let Some(body) = symbols.strip_prefix(PREFIX) else {
        let newer = symbols
            .strip_prefix("ULO")
            .is_some_and(|rest| rest.starts_with(|digit: char| ('2'..='9').contains(&digit)));
        return Err(if newer {
            LicenseError::NeedsNewerApp
        } else {
            LicenseError::Malformed
        });
    };
    BASE32
        .decode(body.as_bytes())
        .ok()
        .filter(|bytes| bytes.len() == KEY_LEN)
        .ok_or(LicenseError::Malformed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LICENSE: License = License {
        number: 0x0123_4567_89AB_CDEF,
        devices: 2,
        issued_at: 1_800_000_000,
    };

    /// A key pair for one test. Never written down anywhere.
    fn throwaway_key() -> SigningKey {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).expect("random bytes");
        SigningKey::from_bytes(&seed)
    }

    fn pair() -> (SigningKey, Verifier) {
        let key = throwaway_key();
        let verifier = Verifier::new(vec![key.verifying_key()]);
        (key, verifier)
    }

    #[test]
    fn a_genuine_key_is_read_back() {
        let (key, verifier) = pair();
        let text = LICENSE.sign(&key);
        assert_eq!(verifier.verify(&text), Ok(LICENSE));
        assert!(text.starts_with("ULO1-"));
        assert!(text.is_ascii() && text.len() < 160, "{}", text.len());
        assert_eq!(LICENSE.number_text(), "0123-4567-89AB-CDEF");
    }

    #[test]
    fn the_way_a_key_was_pasted_does_not_matter() {
        let (key, verifier) = pair();
        let text = LICENSE.sign(&key);
        let variants = [
            text.to_lowercase(),
            text.replace('-', ""),
            text.replace('-', " \r\n"),
            text.replace('-', "\u{2011}"),
            format!("\u{feff}  {text}\n\n"),
            text.replacen("ULO1", "@@@@", 1)
                .replace('0', "o")
                .replace('1', "l")
                .replacen("@@@@", "ulo1", 1),
        ];
        for variant in variants {
            assert_eq!(verifier.verify(&variant), Ok(LICENSE), "{variant:?}");
        }
    }

    #[test]
    fn a_key_changed_in_any_place_is_refused() {
        let (key, verifier) = pair();
        let text = LICENSE.sign(&key);
        for (index, symbol) in text.char_indices().skip(PREFIX.len()) {
            if symbol == '-' {
                continue;
            }
            let other = if symbol == '7' { "8" } else { "7" };
            let mut changed = text.clone();
            changed.replace_range(index..=index, other);
            assert_eq!(
                verifier.verify(&changed),
                Err(LicenseError::NotGenuine),
                "symbol {index}"
            );
        }
    }

    #[test]
    fn what_is_not_a_key_is_called_incomplete() {
        let (key, verifier) = pair();
        let text = LICENSE.sign(&key);
        let cases = [
            String::new(),
            "   ".into(),
            "ULO1".into(),
            "hello".into(),
            text[..text.len() - 1].into(),
            text[5..].into(),
            format!("{text}7"),
            format!("{text}{text}"),
            text.replacen('-', "-U", 1),
            text.replacen('-', "-é", 1),
            "ULO1-".to_owned() + &"A".repeat(5000),
        ];
        for case in cases {
            assert_eq!(
                verifier.verify(&case),
                Err(LicenseError::Malformed),
                "{case:.40?}"
            );
        }
    }

    #[test]
    fn a_key_signed_by_someone_else_is_refused() {
        let (_, verifier) = pair();
        let text = LICENSE.sign(&throwaway_key());
        assert_eq!(verifier.verify(&text), Err(LicenseError::NotGenuine));
    }

    #[test]
    fn a_signature_made_for_another_purpose_is_no_license() {
        let (key, verifier) = pair();
        let record = LICENSE.record();
        let signature = key.sign(&record);
        let text = BASE32.encode(&[&record[..], &signature.to_bytes()].concat());
        assert_eq!(
            verifier.verify(&format!("ULO1-{text}")),
            Err(LicenseError::NotGenuine)
        );
    }

    #[test]
    fn genuine_keys_of_other_products_and_later_formats_are_told_apart() {
        let (key, verifier) = pair();
        let with = |index: usize, value: u8| {
            let mut record = LICENSE.record();
            record[index] = value;
            sign_record(record, &key)
        };
        assert_eq!(
            verifier.verify(&with(1, 9)),
            Err(LicenseError::OtherProduct)
        );
        for later in [with(0, 2), with(2, 2), "ULO2-ABCD".to_owned()] {
            assert_eq!(verifier.verify(&later), Err(LicenseError::NeedsNewerApp));
        }
    }

    #[test]
    fn any_of_several_trusted_keys_is_enough() {
        let (old, new) = (throwaway_key(), throwaway_key());
        let verifier = Verifier::new(vec![old.verifying_key(), new.verifying_key()]);
        assert_eq!(verifier.verify(&LICENSE.sign(&old)), Ok(LICENSE));
        assert_eq!(verifier.verify(&LICENSE.sign(&new)), Ok(LICENSE));
    }

    #[test]
    fn without_a_trusted_key_nothing_is_accepted() {
        let text = LICENSE.sign(&throwaway_key());
        let verifier = Verifier::default();
        assert!(!verifier.can_verify());
        assert_eq!(verifier.verify(&text), Err(LicenseError::NoTrustedKeys));
    }

    #[test]
    fn trusted_keys_are_read_from_text() {
        let key = throwaway_key();
        let hex = HEXLOWER_PERMISSIVE.encode(key.verifying_key().as_bytes());
        let text = format!("# comment\n\n  {}\r\n", hex.to_uppercase());
        let verifier = Verifier::from_text(&text).expect("readable");
        assert_eq!(verifier.verify(&LICENSE.sign(&key)), Ok(LICENSE));

        for broken in ["zz", &hex[1..], &format!("{hex} {hex}"), &"0".repeat(64)] {
            assert!(Verifier::from_text(broken).is_none(), "{broken}");
        }
    }

    #[test]
    fn the_built_in_keys_can_be_read() {
        assert!(Verifier::from_text(TRUSTED_KEYS).is_some());
    }
}
