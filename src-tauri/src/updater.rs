//! The real [`UpdateSource`]: asks the update server and runs the installer
//! through the Tauri updater plugin.
//!
//! The server's address and the key that updates are signed with come from
//! `plugins.updater` in `tauri.conf.json`. Both are empty until the owner has
//! made the key, and a build without them has no update check at all.
//!
//! What an update has to prove (`requireSignedVersion` is on): that it was
//! signed with that key, and for the version the server announced. So a
//! server that was taken over can neither send its own program nor an old
//! version with known faults.

use std::error::Error as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Error, Update, UpdaterExt as _};
use ulo_core::update::{UpdateDetails, UpdateProblem};

use crate::updates::{CancelToken, Progress, UpdateSource};

/// The whole answer to "is there a new version", a few kilobytes.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a download may stand still. It has no limit as a whole: a slow
/// line takes long, and the user can break it off.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// What is shown of the release notes, in characters.
const NOTES_LIMIT: usize = 4000;

type CloseApp = Box<dyn Fn() + Send + Sync>;

pub struct PluginUpdates<R: Runtime> {
    app: AppHandle<R>,
    found: Mutex<Option<Update>>,
    /// The package that belongs to `found`, checked to be genuine.
    package: Mutex<Option<Vec<u8>>>,
    /// Closes the overlays just before the Windows installer ends the app.
    /// Only set while installing; the plugin wants its hook earlier.
    close: Arc<Mutex<Option<CloseApp>>>,
}

impl<R: Runtime> PluginUpdates<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self {
            app,
            found: Mutex::default(),
            package: Mutex::default(),
            close: Arc::default(),
        }
    }
}

/// Whether the configuration names a server and a key. A value that is
/// there but empty counts as missing.
fn is_configured(updater: Option<&serde_json::Value>) -> bool {
    updater.is_some_and(|updater| {
        let key = updater["pubkey"].as_str().unwrap_or_default();
        let servers = updater["endpoints"].as_array().map_or(0, Vec::len);
        !key.trim().is_empty() && servers > 0
    })
}

fn install_problem(error: &Error) -> UpdateProblem {
    match error {
        Error::PreviousAppNotRestored(_) => UpdateProblem::AppDisplaced,
        _ => UpdateProblem::InstallFailed,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs network work to its end, or until `cancel` breaks it off.
fn run<T: Send + 'static>(
    cancel: &CancelToken,
    work: impl Future<Output = Result<T, UpdateProblem>> + Send + 'static,
) -> Result<T, UpdateProblem> {
    let task = tauri::async_runtime::spawn(work);
    let abort = task.inner().abort_handle();
    cancel.on_cancel(move || abort.abort());
    // An error here means that it was broken off; nobody reads the result.
    tauri::async_runtime::block_on(task).unwrap_or(Err(UpdateProblem::Offline))
}

/// The error texts name addresses and paths, so they are never logged; what
/// is made of them here is.
fn check_problem(error: &Error) -> UpdateProblem {
    match error {
        Error::Reqwest(error) => {
            // An answer that is no JSON came from something that is not the
            // update server, such as the sign-in page of a hotel network.
            let unreadable = error
                .source()
                .is_some_and(|source| source.is::<serde_json::Error>());
            if error.is_builder() || unreadable {
                UpdateProblem::BadAnswer
            } else {
                UpdateProblem::Offline
            }
        }
        _ => UpdateProblem::BadAnswer,
    }
}

fn download_problem(error: &Error) -> UpdateProblem {
    match error {
        Error::Reqwest(error) if !error.is_builder() => UpdateProblem::Offline,
        Error::Reqwest(_) | Error::Network(_) => UpdateProblem::BadAnswer,
        // What is left is all about the signature.
        _ => UpdateProblem::NotGenuine,
    }
}

/// The release notes as they are shown.
fn notes(update: &Update) -> Option<String> {
    let text = update.body.as_deref()?.trim();
    (!text.is_empty()).then(|| text.chars().take(NOTES_LIMIT).collect())
}

/// How much has arrived, once the server said how much there is.
fn percent(received: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|total| *total > 0)?;
    u8::try_from((received.min(total) * 100) / total).ok()
}

impl<R: Runtime> UpdateSource for PluginUpdates<R> {
    fn supported(&self) -> bool {
        is_configured(self.app.config().plugins.0.get("updater"))
    }

    fn check(&self, cancel: &CancelToken) -> Result<Option<UpdateDetails>, UpdateProblem> {
        let (app, close) = (self.app.clone(), self.close.clone());
        let updater = self
            .app
            .updater_builder()
            .timeout(CHECK_TIMEOUT)
            .configure_client(|client| {
                client
                    .connect_timeout(CONNECT_TIMEOUT)
                    .read_timeout(STALL_TIMEOUT)
                    // Also for the package and for redirects. Tests use a
                    // plain server on this computer.
                    .https_only(!cfg!(debug_assertions))
            })
            .on_before_exit(move || {
                if let Some(close) = lock(&close).take() {
                    close();
                }
                // What the plugin does when it is not told otherwise.
                app.cleanup_before_exit();
            })
            .build()
            .map_err(|error| check_problem(&error))?;
        let found = run(cancel, async move {
            updater.check().await.map_err(|error| check_problem(&error))
        })?;
        let details = found.as_ref().map(|update| UpdateDetails {
            version: update.version.clone(),
            notes: notes(update),
        });
        *lock(&self.found) = found;
        *lock(&self.package) = None;
        Ok(details)
    }

    fn download(&self, cancel: &CancelToken, progress: Progress) -> Result<(), UpdateProblem> {
        let Some(update) = lock(&self.found).clone() else {
            return Err(UpdateProblem::BadAnswer);
        };
        let package = run(cancel, async move {
            let (mut received, mut shown) = (0, None);
            let arrived = move |chunk: usize, total: Option<u64>| {
                received += chunk as u64;
                let now = percent(received, total);
                if now != shown
                    && let Some(percent) = now
                {
                    shown = now;
                    progress(percent);
                }
            };
            // This also checks the signature.
            update
                .download(arrived, || {})
                .await
                .map_err(|error| download_problem(&error))
        })?;
        *lock(&self.package) = Some(package);
        Ok(())
    }

    fn install(&self, close: CloseApp) -> Result<(), UpdateProblem> {
        let (Some(update), Some(package)) = (lock(&self.found).clone(), lock(&self.package).take())
        else {
            return Err(UpdateProblem::InstallFailed);
        };
        *lock(&self.close) = Some(close);
        let result = update.install(&package);
        *lock(&self.close) = None;
        result.map_err(|error| {
            let problem = install_problem(&error);
            if problem == UpdateProblem::InstallFailed {
                // The user can try again without another download.
                *lock(&self.package) = Some(package);
            }
            problem
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU8, Ordering};

    use data_encoding::BASE64;
    use minisign::{KeyAlgorithm, KeyPair};
    use serde_json::{Value, json};
    use tauri::test::{MockRuntime, mock_builder};

    use super::*;

    const PACKAGE: &[u8] = b"a new version of the app";

    /// An update server on this computer, and the key it signs with.
    struct Server {
        address: String,
        keys: KeyPair,
    }

    /// What the server has at `/manifest` and `/package`.
    struct Site {
        manifest: String,
        package: Vec<u8>,
    }

    impl Server {
        /// Answers every request from what `site` makes of the address.
        fn start(site: impl FnOnce(&Self) -> Site) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let address = format!("http://{}", listener.local_addr().expect("address"));
            let keys =
                KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).expect("key pair");
            let server = Self { address, keys };
            let site = site(&server);
            std::thread::spawn(move || {
                for connection in listener.incoming() {
                    let Ok(mut connection) = connection else {
                        return;
                    };
                    let mut lines = BufReader::new(connection.try_clone().expect("clone")).lines();
                    let request = lines.next().and_then(Result::ok).unwrap_or_default();
                    // The rest of the request, up to the empty line.
                    while lines
                        .next()
                        .and_then(Result::ok)
                        .is_some_and(|line| !line.is_empty())
                    {}
                    let body = match request.split(' ').nth(1) {
                        Some("/manifest") => site.manifest.as_bytes(),
                        Some("/package") => &site.package,
                        _ => {
                            let _ = connection.write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                            continue;
                        }
                    };
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = connection.write_all(head.as_bytes());
                    let _ = connection.write_all(body);
                }
            });
            server
        }

        fn public_key(&self) -> String {
            let text = self.keys.pk.to_box().expect("box").into_string();
            BASE64.encode(text.as_bytes())
        }

        /// A signature as `tauri signer sign` makes it, with the version it
        /// is for.
        fn sign(&self, package: &[u8], version: Option<&str>) -> String {
            let version = version.map_or(String::new(), |version| format!("\tversion:{version}"));
            let comment = format!("timestamp:1800000000\tfile:package{version}");
            let signature = minisign::sign(
                None,
                &self.keys.sk,
                std::io::Cursor::new(package),
                Some(&comment),
                None,
            )
            .expect("sign");
            BASE64.encode(signature.into_string().as_bytes())
        }

        /// The announcement of `version` for every system.
        fn manifest(&self, version: &str, signature: &str) -> String {
            let package = json!({
                "url": format!("{}/package", self.address),
                "signature": signature,
            });
            let platforms: serde_json::Map<String, Value> = [
                "windows-x86_64",
                "darwin-aarch64",
                "linux-x86_64",
                "linux-aarch64",
            ]
            .into_iter()
            .map(|platform| (platform.to_owned(), package.clone()))
            .collect();
            json!({
                "version": version,
                "notes": "  Better.\n",
                "platforms": platforms,
            })
            .to_string()
        }

        /// The app, set up to look at this server.
        fn app(&self) -> tauri::App<MockRuntime> {
            app_looking_at(&format!("{}/manifest", self.address), &self.public_key())
        }
    }

    fn app_looking_at(address: &str, key: &str) -> tauri::App<MockRuntime> {
        let mut context = crate::context();
        let updater = context
            .config_mut()
            .plugins
            .0
            .get_mut("updater")
            .expect("tauri.conf.json configures the updater");
        updater["pubkey"] = json!(key);
        updater["endpoints"] = json!([address]);
        mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(context)
            .expect("build app")
    }

    fn silent() -> Progress {
        Box::new(|_| {})
    }

    #[test]
    fn a_new_version_is_found_downloaded_and_found_genuine() {
        let server = Server::start(|server| Site {
            manifest: server.manifest("99.0.0", &server.sign(PACKAGE, Some("99.0.0"))),
            package: PACKAGE.to_vec(),
        });
        let app = server.app();
        let source = PluginUpdates::new(app.handle().clone());
        assert!(source.supported());
        let found = source.check(&CancelToken::default()).expect("check");
        assert_eq!(
            found,
            Some(UpdateDetails {
                version: "99.0.0".into(),
                notes: Some("Better.".into()),
            })
        );
        let shown = Arc::new(AtomicU8::new(0));
        let last = shown.clone();
        let progress: Progress = Box::new(move |percent| last.store(percent, Ordering::SeqCst));
        source
            .download(&CancelToken::default(), progress)
            .expect("download");
        assert_eq!(shown.load(Ordering::SeqCst), 100);
        assert_eq!(lock(&source.package).as_deref(), Some(PACKAGE));
    }

    #[test]
    fn an_app_that_was_not_put_back_is_a_problem_of_its_own() {
        assert_eq!(
            install_problem(&Error::PreviousAppNotRestored("/somewhere".into())),
            UpdateProblem::AppDisplaced
        );
        assert_eq!(
            install_problem(&Error::BinaryNotFoundInArchive),
            UpdateProblem::InstallFailed
        );
    }

    #[test]
    fn this_version_and_older_ones_are_no_update() {
        for version in [env!("CARGO_PKG_VERSION"), "0.0.0"] {
            let server = Server::start(|server| Site {
                manifest: server.manifest(version, "unused"),
                package: Vec::new(),
            });
            let app = server.app();
            let source = PluginUpdates::new(app.handle().clone());
            assert_eq!(source.check(&CancelToken::default()), Ok(None));
            assert!(source.download(&CancelToken::default(), silent()).is_err());
        }
    }

    /// Everything a taken-over server could send in place of a real update.
    #[test]
    fn what_was_not_signed_for_this_version_is_thrown_away() {
        type MakeSite = fn(&Server) -> Site;
        let sites: [(&str, MakeSite); 4] = [
            ("another program", |server| Site {
                manifest: server.manifest("99.0.0", &server.sign(PACKAGE, Some("99.0.0"))),
                package: b"something else entirely".to_vec(),
            }),
            ("an old version called new", |server| Site {
                manifest: server.manifest("99.0.0", &server.sign(PACKAGE, Some("0.0.1"))),
                package: PACKAGE.to_vec(),
            }),
            ("a signature without a version", |server| Site {
                manifest: server.manifest("99.0.0", &server.sign(PACKAGE, None)),
                package: PACKAGE.to_vec(),
            }),
            ("no signature", |server| Site {
                manifest: server.manifest("99.0.0", ""),
                package: PACKAGE.to_vec(),
            }),
        ];
        for (what, site) in sites {
            let server = Server::start(site);
            let app = server.app();
            let source = PluginUpdates::new(app.handle().clone());
            let found = source.check(&CancelToken::default()).expect("check");
            assert!(found.is_some(), "{what}");
            assert_eq!(
                source.download(&CancelToken::default(), silent()),
                Err(UpdateProblem::NotGenuine),
                "{what}"
            );
            assert!(lock(&source.package).is_none(), "{what}");
            assert_eq!(
                source.install(Box::new(|| panic!("nothing to install"))),
                Err(UpdateProblem::InstallFailed),
                "{what}"
            );
        }

        // Signed, but with somebody else's key.
        let other = Server::start(|_| Site {
            manifest: String::new(),
            package: Vec::new(),
        });
        let server = Server::start(|server| Site {
            manifest: server.manifest("99.0.0", &other.sign(PACKAGE, Some("99.0.0"))),
            package: PACKAGE.to_vec(),
        });
        let app = server.app();
        let source = PluginUpdates::new(app.handle().clone());
        source.check(&CancelToken::default()).expect("check");
        assert_eq!(
            source.download(&CancelToken::default(), silent()),
            Err(UpdateProblem::NotGenuine)
        );
    }

    #[test]
    fn an_answer_that_is_no_announcement_is_told_from_no_answer() {
        for answer in ["<html>Sign in to the hotel network</html>", "{}"] {
            let server = Server::start(|_| Site {
                manifest: answer.into(),
                package: Vec::new(),
            });
            let app = server.app();
            let source = PluginUpdates::new(app.handle().clone());
            assert_eq!(
                source.check(&CancelToken::default()),
                Err(UpdateProblem::BadAnswer),
                "{answer}"
            );
        }

        // A port nobody listens on, as with the network gone.
        let free = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = format!("http://{}/manifest", free.local_addr().expect("address"));
        drop(free);
        let app = app_looking_at(&address, "unused");
        let source = PluginUpdates::new(app.handle().clone());
        assert_eq!(
            source.check(&CancelToken::default()),
            Err(UpdateProblem::Offline)
        );
    }

    #[test]
    fn a_server_that_never_answers_can_be_given_up() {
        let silent = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = format!("http://{}/manifest", silent.local_addr().expect("address"));
        let app = app_looking_at(&address, "unused");
        let source = PluginUpdates::new(app.handle().clone());
        let token = CancelToken::default();
        let cancel = token.clone();
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let connection = silent.accept();
            cancel.cancel();
            drop(connection);
        });
        assert!(source.check(&token).is_err());
        assert!(started.elapsed() < CHECK_TIMEOUT / 2);
    }

    #[test]
    fn a_build_without_a_key_or_a_server_does_not_look() {
        assert!(!is_configured(None));
        let build = |key: &str, servers: Value| {
            is_configured(Some(&json!({ "pubkey": key, "endpoints": servers })))
        };
        assert!(!build("", json!([])));
        assert!(!build(" ", json!(["https://updates.invalid/x"])));
        assert!(!build("key", json!([])));
        assert!(build("key", json!(["https://updates.invalid/x"])));
    }

    /// The settings that protect an update must not get lost.
    #[test]
    fn the_shipped_configuration_is_strict() {
        let context = crate::context::<MockRuntime>();
        let updater = &context.config().plugins.0["updater"];
        assert_eq!(updater["requireSignedVersion"], true);
        for loosened in [
            "dangerousInsecureTransportProtocol",
            "dangerousAcceptInvalidCerts",
            "dangerousAcceptInvalidHostnames",
            "allowDowngrades",
        ] {
            assert!(updater[loosened].is_null(), "{loosened} must stay unset");
        }
        for server in updater["endpoints"].as_array().expect("a list") {
            assert!(server.as_str().expect("text").starts_with("https://"));
        }
    }

    #[test]
    fn progress_is_only_told_when_the_size_is_known() {
        assert_eq!(percent(5, None), None);
        assert_eq!(percent(5, Some(0)), None);
        assert_eq!(percent(0, Some(10)), Some(0));
        assert_eq!(percent(5, Some(10)), Some(50));
        // More than announced.
        assert_eq!(percent(11, Some(10)), Some(100));
    }
}
