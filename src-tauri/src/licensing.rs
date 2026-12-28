//! Keeps the license key: reads it when the app starts, takes a new one, and
//! tells the engine what the user's version includes. What a version
//! includes is decided in `ulo_core::plan`, whether a key is genuine in
//! `ulo_license`.
//!
//! The database only holds the text of the key. It is checked at every
//! start, so editing the database unlocks nothing.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ulo_core::ipc::{CommandError, ErrorCode};
use ulo_core::plan::{
    Capabilities, DEVICES_PER_LICENSE, Feature, LicenseDetails, LicenseStatus, NeedsPro, Tier,
};
use ulo_license::{License, Verifier};
use ulo_storage::Storage;

use crate::overlays::OverlayService;
use crate::shortcuts::WithStorage;

/// The verifier the app runs with: the public keys built into it. A debug
/// build takes others from `ULO_LICENSE_PUBLIC_KEY`, so that development and
/// the end-to-end test can use a key pair of their own.
pub fn verifier() -> Verifier {
    #[cfg(debug_assertions)]
    if let Some(verifier) = std::env::var("ULO_LICENSE_PUBLIC_KEY")
        .ok()
        .and_then(|text| Verifier::from_text(&text))
    {
        return verifier;
    }
    Verifier::built_in()
}

#[derive(Debug, Clone, Copy, Default)]
struct State {
    license: Option<License>,
    stored_key_rejected: bool,
}

impl State {
    fn capabilities(&self) -> Capabilities {
        self.tier().capabilities()
    }

    fn tier(&self) -> Tier {
        if self.license.is_some() {
            Tier::Pro
        } else {
            Tier::Free
        }
    }
}

pub struct Licensing {
    verifier: Verifier,
    storage: WithStorage,
    host: Arc<dyn OverlayService>,
    state: Mutex<State>,
    /// Held while the key changes, until the engine knows, so that two
    /// changes cannot reach the database and the engine in different order.
    changing: Mutex<()>,
}

impl std::fmt::Debug for Licensing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Licensing").finish_non_exhaustive()
    }
}

/// How a refusal reaches the frontend. The texts are made for the user.
pub fn needs_pro(refusal: NeedsPro) -> CommandError {
    CommandError::new(ErrorCode::NeedsPro, refusal.to_string())
}

impl Licensing {
    /// Reads the stored key and sets the engine up for it. Called before
    /// the first command can run.
    pub fn start(verifier: Verifier, storage: WithStorage, host: Arc<dyn OverlayService>) -> Self {
        let mut stored = None;
        storage(&mut |storage| match storage.license().get() {
            Ok(license) => stored = license,
            Err(error) => {
                tracing::error!(error = %error.log_safe(), "could not read the license key");
            }
        });
        let license = stored
            .as_ref()
            .and_then(|stored| verifier.verify(&stored.key).ok());
        let state = State {
            license,
            stored_key_rejected: stored.is_some() && license.is_none(),
        };
        if state.stored_key_rejected {
            // The key stays stored: a later version may accept it.
            tracing::warn!("the stored license key was not accepted");
        }
        host.set_plan(state.capabilities());
        Self {
            verifier,
            storage,
            host,
            state: Mutex::new(state),
            changing: Mutex::new(()),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn status(&self) -> LicenseStatus {
        let state = *self.state();
        LicenseStatus {
            tier: state.tier(),
            capabilities: state.capabilities(),
            license: state.license.map(|license| LicenseDetails {
                number: license.number_text(),
                devices: license.devices,
                issued_at: license.issued_at,
            }),
            stored_key_rejected: state.stored_key_rejected,
            devices_per_license: DEVICES_PER_LICENSE,
        }
    }

    /// What the user's version includes, to ask a rule of `ulo_core::plan`.
    pub fn capabilities(&self) -> Capabilities {
        self.state().capabilities()
    }

    /// Fails with `needsPro` when the user's version does not include
    /// `feature`. For features the engine knows nothing of; what an overlay
    /// may be is checked by the engine itself.
    // Used by saved layouts (Phase 8).
    #[allow(dead_code)]
    pub fn require(&self, feature: Feature) -> Result<(), CommandError> {
        self.capabilities().require(feature).map_err(needs_pro)
    }

    /// Takes a license key and switches Pro on. A key that is not accepted
    /// or could not be saved changes nothing: an earlier key stays in use.
    pub fn activate(&self, key: &str) -> Result<LicenseStatus, CommandError> {
        let license = self
            .verifier
            .verify(key)
            .map_err(|error| CommandError::new(ErrorCode::LicenseInvalid, error.to_string()))?;
        self.change(Some(license), |storage| storage.license().set(key))
    }

    /// Takes the key off this device, for a user who moves to another one.
    /// What was set up with Pro stays as it is.
    pub fn remove(&self) -> Result<LicenseStatus, CommandError> {
        self.change(None, |storage| storage.license().clear().map(|_| ()))
    }

    fn change(
        &self,
        license: Option<License>,
        store: impl Fn(&Storage) -> Result<(), ulo_storage::StorageError>,
    ) -> Result<LicenseStatus, CommandError> {
        let _in_order = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut saved = Ok(());
        (self.storage)(&mut |storage| saved = store(storage));
        saved.map_err(|error| {
            tracing::error!(error = %error.log_safe(), "could not save the license key");
            CommandError::new(ErrorCode::Storage, "Could not save the license key.")
        })?;
        let state = State {
            license,
            stored_key_rejected: false,
        };
        *self.state() = state;
        self.host.set_plan(state.capabilities());
        Ok(self.status())
    }
}

#[cfg(test)]
pub mod testing {
    //! License keys for tests, signed with a key that exists only in memory.

    use ulo_license::{License, SigningKey, Verifier};

    #[derive(Debug, Clone)]
    pub struct TestSeller(SigningKey);

    impl TestSeller {
        pub fn new() -> Self {
            let mut seed = [0; 32];
            getrandom::fill(&mut seed).expect("random bytes");
            Self(SigningKey::from_bytes(&seed))
        }

        pub fn verifier(&self) -> Verifier {
            Verifier::new(vec![self.0.verifying_key()])
        }

        pub fn key(&self, number: u64) -> String {
            License {
                number,
                devices: 2,
                issued_at: 1_800_000_000,
            }
            .sign(&self.0)
        }
    }
}
