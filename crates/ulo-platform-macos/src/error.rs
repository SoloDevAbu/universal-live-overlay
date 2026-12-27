use objc2_foundation::NSError;

/// Errors of the macOS capture and rendering pipeline.
///
/// Messages never contain window titles, application names or screen content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MacError {
    #[error("no Metal device is available")]
    NoMetalDevice,
    #[error("Metal: {0}")]
    Metal(String),
    #[error("could not allocate a {width}x{height} surface")]
    SurfaceAllocation { width: u32, height: u32 },
    #[error("the frame or target size is empty")]
    EmptySize,
    #[error("Screen Recording permission has not been granted")]
    PermissionDenied,
    #[error("the capture source is no longer available")]
    SourceUnavailable,
    #[error("ScreenCaptureKit: {0}")]
    Capture(String),
    #[error("the app's own windows could not be kept out of the capture")]
    SelfExclusion,
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
}

impl MacError {
    pub(crate) fn metal(context: &str, error: &NSError) -> Self {
        Self::Metal(format!("{context} ({})", describe(error)))
    }

    pub(crate) fn capture(context: &str, error: &NSError) -> Self {
        // -3801 is SCStreamErrorUserDeclined: the user (or the system policy)
        // has not allowed screen recording for this process.
        if error.code() == -3801 {
            return Self::PermissionDenied;
        }
        Self::Capture(format!("{context} ({})", describe(error)))
    }
}

/// Domain and code only. The localized description is left out on purpose:
/// it is written for end users and may name applications or windows.
fn describe(error: &NSError) -> String {
    format!("{} {}", error.domain(), error.code())
}
