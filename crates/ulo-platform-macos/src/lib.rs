//! macOS implementation: ScreenCaptureKit, Metal and AppKit overlay windows.
//! The crate is empty on every other system.
#![cfg(target_os = "macos")]

use objc2_foundation::{NSOperatingSystemVersion, NSProcessInfo};

/// Oldest macOS release the capture pipeline supports.
pub const MIN_MACOS_MAJOR: isize = 14;

/// Whether this macOS release offers the ScreenCaptureKit features the app
/// needs. This says nothing about the Screen Recording permission.
pub fn is_capture_supported() -> bool {
    let minimum = NSOperatingSystemVersion {
        majorVersion: MIN_MACOS_MAJOR,
        minorVersion: 0,
        patchVersion: 0,
    };
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(minimum)
}

#[cfg(test)]
mod tests {
    #[test]
    fn build_and_test_machines_run_a_supported_release() {
        assert!(super::is_capture_supported());
    }
}
