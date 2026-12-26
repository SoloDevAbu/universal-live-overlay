//! Error type of the Windows platform crate.

/// Everything that can go wrong in the Windows capture and rendering code.
///
/// Messages never contain window titles or screen content.
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    /// Windows Graphics Capture does not exist on this Windows build.
    #[error("Windows Graphics Capture is not available on this system")]
    CaptureUnsupported,
    /// The captured window was closed or the captured monitor went away.
    #[error("the capture source is no longer available")]
    SourceLost,
    /// The GPU device was removed or reset. Everything built on it must be recreated.
    #[error("the graphics device was lost")]
    DeviceLost,
    /// A shader failed to compile. Carries the compiler output.
    #[error("shader compilation failed: {0}")]
    Shader(String),
    /// A caller passed a value that cannot be used.
    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),
    /// An operating system call failed.
    #[error("{context}: {source}")]
    Os {
        /// What the crate was doing.
        context: &'static str,
        /// The system's error.
        #[source]
        source: windows::core::Error,
    },
}

/// Result type of the Windows platform crate.
pub type Result<T> = std::result::Result<T, PlatformError>;

/// Attaches what was being done to a system error.
pub(crate) trait Context<T> {
    fn context(self, context: &'static str) -> Result<T>;
}

impl<T> Context<T> for windows::core::Result<T> {
    fn context(self, context: &'static str) -> Result<T> {
        self.map_err(|source| PlatformError::Os { context, source })
    }
}
