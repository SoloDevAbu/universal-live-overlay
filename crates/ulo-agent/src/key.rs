//! Keys, and how two sides prove to each other that they know the same one.
//!
//! The user gives an agent a key once. The app keeps a [`Verifier`] made from
//! it. When the helper connects, each side sends a random number and gets it
//! back signed with the verifier, so the key never goes over the channel: a
//! program that pretends to be the app does not learn it, and one that
//! listened to an earlier connection cannot repeat it.

use data_encoding::BASE64URL_NOPAD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

const PREFIX: &str = "ulo";
const VERIFIER_CONTEXT: &[u8] = b"ulo-agent-v1";

/// What the app recognises a key by. As secret as the key itself.
pub type Verifier = [u8; 32];
pub(crate) type Nonce = [u8; 32];
pub(crate) type Proof = [u8; 32];

/// The key an agent has: `ulo_<agent>_<secret>`.
#[derive(Clone, PartialEq, Eq)]
pub struct AgentKey {
    pub(crate) agent: i64,
    secret: Secret,
}

/// The part of a key that nobody can guess.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret([u8; 32]);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<secret>")
    }
}

impl std::fmt::Debug for AgentKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AgentKey of agent {}", self.agent)
    }
}

/// The system has no random numbers to give.
#[derive(Debug, thiserror::Error)]
#[error("no random numbers: {0}")]
pub struct NoRandomness(#[from] getrandom::Error);

pub(crate) fn random() -> Result<[u8; 32], NoRandomness> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)?;
    Ok(bytes)
}

impl Secret {
    pub fn new() -> Result<Self, NoRandomness> {
        random().map(Self)
    }

    pub fn verifier(&self) -> Verifier {
        Sha256::new()
            .chain_update(VERIFIER_CONTEXT)
            .chain_update(self.0)
            .finalize()
            .into()
    }

    /// The whole key, as the user passes it on.
    pub fn key_for(&self, agent: i64) -> String {
        format!("{PREFIX}_{agent}_{}", BASE64URL_NOPAD.encode(&self.0))
    }
}

impl AgentKey {
    /// Reads a key. `None` when the text is not one.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().splitn(3, '_');
        if parts.next() != Some(PREFIX) {
            return None;
        }
        let agent = parts.next()?.parse().ok()?;
        let secret = BASE64URL_NOPAD.decode(parts.next()?.as_bytes()).ok()?;
        Some(Self {
            agent,
            secret: Secret(secret.try_into().ok()?),
        })
    }

    pub(crate) fn verifier(&self) -> Verifier {
        self.secret.verifier()
    }
}

/// Which side a proof is from, so that neither can be handed its own back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    App,
    Helper,
}

/// The two random numbers of one connection.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Nonces {
    pub helper: Nonce,
    pub app: Nonce,
}

impl Nonces {
    fn mac(&self, verifier: &Verifier, side: Side) -> Hmac<Sha256> {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(verifier)
            .expect("HMAC takes keys of any length");
        mac.update(match side {
            Side::App => b"app",
            Side::Helper => b"helper",
        });
        mac.update(&self.helper);
        mac.update(&self.app);
        mac
    }

    pub fn proof(&self, verifier: &Verifier, side: Side) -> Proof {
        self.mac(verifier, side).finalize().into_bytes().into()
    }

    /// Whether `proof` shows that `side` knows the key. Takes the same time
    /// for every wrong proof.
    pub fn is_proven(&self, verifier: &Verifier, side: Side, proof: &Proof) -> bool {
        self.mac(verifier, side).verify_slice(proof).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_reads_back_and_nothing_else_does() {
        let secret = Secret::new().expect("random");
        let text = secret.key_for(12);
        let key = AgentKey::parse(&format!(" {text}\n")).expect("key");
        assert_eq!((key.agent, key.verifier()), (12, secret.verifier()));
        assert!(!format!("{key:?} {secret:?}").contains(&text[7..]));
        for wrong in ["", "ulo", "ulo_12", "ulo_x_AAAA", "ulo_12_AAAA", &text[1..]] {
            assert_eq!(AgentKey::parse(wrong), None, "{wrong}");
        }
        assert_ne!(Secret::new().expect("random"), secret);
    }

    #[test]
    fn a_proof_holds_for_one_key_one_side_and_one_connection() {
        let verifier = Secret::new().expect("random").verifier();
        let nonces = Nonces {
            helper: [1; 32],
            app: [2; 32],
        };
        let proof = nonces.proof(&verifier, Side::App);
        assert!(nonces.is_proven(&verifier, Side::App, &proof));
        assert!(!nonces.is_proven(&verifier, Side::Helper, &proof));
        assert!(!nonces.is_proven(&[0; 32], Side::App, &proof));
        let another = Nonces {
            app: [3; 32],
            ..nonces
        };
        assert!(!another.is_proven(&verifier, Side::App, &proof));
    }
}
