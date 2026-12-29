//! The private channel between helper and app.
//!
//! On Windows it is a named pipe that only its owner may open and that does
//! not exist on the network; its name is new with every start of the app. On
//! macOS (and Linux, for development) it is a socket in a folder that only
//! its owner may enter. In both cases a file in the app's data folder says
//! where it is.

use std::io;
use std::path::{Path, PathBuf};

use interprocess::local_socket::tokio::prelude::*;
use interprocess::local_socket::tokio::{Listener, Stream};
use interprocess::local_socket::{ConnectOptions, ListenerOptions, Name};

/// The folder in the app's data folder.
const FOLDER: &str = "agent";
/// The file in it that says where the channel is.
const ADDRESS_FILE: &str = "address";

fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join(FOLDER)
}

/// The app's end. Closing it takes the traces away.
#[derive(Debug)]
pub(crate) struct Endpoint {
    /// Only `None` while this is dropped.
    listener: Option<Listener>,
    folder: PathBuf,
    address: String,
}

impl Endpoint {
    /// Opens the channel. Needs a Tokio runtime.
    pub fn open(data_dir: &Path) -> io::Result<Self> {
        let folder = folder(data_dir);
        create_private_folder(&folder)?;
        let address = new_address(&folder)?;
        let options = ListenerOptions::new().name(name(&address)?);
        let listener = private(options)?.create_tokio()?;
        std::fs::write(folder.join(ADDRESS_FILE), &address)?;
        Ok(Self {
            listener: Some(listener),
            folder,
            address,
        })
    }

    pub async fn accept(&self) -> io::Result<Stream> {
        match &self.listener {
            Some(listener) => listener.accept().await,
            None => Err(io::ErrorKind::NotConnected.into()),
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.folder.join(ADDRESS_FILE));
        // Takes the socket away, so that its folder can follow.
        drop(self.listener.take());
        clean_up(&self.address, &self.folder);
    }
}

/// Connects to the running app. Fails when there is none, or when the user
/// has not let agents in.
pub(crate) async fn connect(data_dir: &Path) -> io::Result<Stream> {
    let address = std::fs::read_to_string(folder(data_dir).join(ADDRESS_FILE))?;
    ConnectOptions::new()
        .name(name(&address)?)
        .connect_tokio()
        .await
}

#[cfg(windows)]
mod system {
    use interprocess::local_socket::{GenericNamespaced, ToNsName};
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    use widestring::u16cstr;

    use super::*;

    /// The data folder is the user's own already.
    pub fn create_private_folder(folder: &Path) -> io::Result<()> {
        std::fs::create_dir_all(folder)
    }

    pub fn new_address(_folder: &Path) -> io::Result<String> {
        let random = crate::key::random().map_err(io::Error::other)?;
        let suffix = data_encoding::HEXLOWER.encode(&random[..16]);
        Ok(format!("universal-live-overlay-agent-{suffix}"))
    }

    /// A pipe is gone with its last handle.
    pub fn clean_up(_address: &str, _folder: &Path) {}

    pub fn name(address: &str) -> io::Result<Name<'_>> {
        address.to_ns_name::<GenericNamespaced>()
    }

    /// Only for whoever owns the pipe, and nothing inherited: by default
    /// everybody on the computer could read from it. The library refuses
    /// connections from other computers, and a name that is in use already.
    pub fn private(options: ListenerOptions<'_>) -> io::Result<ListenerOptions<'_>> {
        let only_owner = SecurityDescriptor::deserialize(u16cstr!("D:P(A;;GA;;;OW)"))?;
        Ok(options.security_descriptor(only_owner))
    }
}

#[cfg(unix)]
mod system {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    use interprocess::local_socket::{GenericFilePath, ToFsName};

    use super::*;

    /// Longest path of a socket that every system takes; macOS has 104 bytes
    /// for it with the closing zero.
    const MAX_PATH: usize = 100;

    pub fn create_private_folder(folder: &Path) -> io::Result<()> {
        if let Some(parent) = folder.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::DirBuilder::new().mode(0o700).create(folder) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !std::fs::symlink_metadata(folder)?.is_dir() {
                    return Err(error);
                }
                std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
            }
            result => result,
        }
    }

    pub fn new_address(folder: &Path) -> io::Result<String> {
        let mut path = folder.join("socket");
        if path.as_os_str().len() > MAX_PATH {
            // A long user name. A new folder of its own, so that nobody can
            // have put anything there before.
            let random = crate::key::random().map_err(io::Error::other)?;
            let name = format!("ulo-{}", data_encoding::HEXLOWER.encode(&random[..8]));
            let folder = std::env::temp_dir().join(name);
            std::fs::DirBuilder::new().mode(0o700).create(&folder)?;
            path = folder.join("socket");
        } else if let Err(error) = std::fs::remove_file(&path)
            // Left from an app that was ended the hard way.
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        path.into_os_string()
            .into_string()
            .map_err(|_| io::ErrorKind::InvalidInput.into())
    }

    /// Removes the folder made for a socket with a long path.
    pub fn clean_up(address: &str, folder: &Path) {
        if let Some(parent) = Path::new(address).parent()
            && parent != folder
        {
            let _ = std::fs::remove_dir(parent);
        }
    }

    pub fn name(address: &str) -> io::Result<Name<'_>> {
        address.to_fs_name::<GenericFilePath>()
    }

    /// The folder keeps everybody else out.
    #[allow(clippy::unnecessary_wraps)]
    pub fn private(options: ListenerOptions<'_>) -> io::Result<ListenerOptions<'_>> {
        Ok(options)
    }
}

use system::{clean_up, create_private_folder, name, new_address, private};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempDir;

    #[tokio::test]
    async fn a_closed_channel_leaves_nothing_to_connect_to() {
        let dir = TempDir::new();
        assert!(connect(dir.path()).await.is_err());
        let endpoint = Endpoint::open(dir.path()).expect("open");
        let (near, far) = tokio::join!(connect(dir.path()), endpoint.accept());
        near.expect("connect");
        far.expect("accept");
        drop(endpoint);
        assert!(connect(dir.path()).await.is_err());
        let left = std::fs::read_dir(folder(dir.path()))
            .expect("folder")
            .count();
        assert_eq!(left, 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_owner_can_enter_the_folder() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new();
        std::fs::create_dir_all(folder(dir.path())).expect("an open folder");
        let endpoint = Endpoint::open(dir.path()).expect("open");
        let mode = std::fs::metadata(folder(dir.path()))
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        // What an app that was ended the hard way leaves is in nobody's way.
        std::mem::forget(endpoint);
        Endpoint::open(dir.path()).expect("open again");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_long_path_is_no_obstacle() {
        let dir = TempDir::new();
        let deep = dir.path().join("a".repeat(120));
        let endpoint = Endpoint::open(&deep).expect("open");
        let (near, far) = tokio::join!(connect(&deep), endpoint.accept());
        near.expect("connect");
        far.expect("accept");
        let socket = PathBuf::from(&endpoint.address);
        assert!(socket.exists());
        drop(endpoint);
        assert!(!socket.parent().expect("folder").exists());
    }
}
