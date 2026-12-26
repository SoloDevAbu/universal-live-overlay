//! The single place where the app crate chooses a platform implementation.

/// Whether the operating system offers the capture API the app needs.
pub fn is_capture_supported() -> bool {
    #[cfg(windows)]
    {
        ulo_platform_windows::is_capture_supported()
    }
    #[cfg(target_os = "macos")]
    {
        ulo_platform_macos::is_capture_supported()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}
