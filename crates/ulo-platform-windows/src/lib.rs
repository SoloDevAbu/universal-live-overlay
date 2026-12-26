//! Windows implementation: Windows Graphics Capture, Direct3D 11 / DXGI and
//! Win32 overlay windows. The crate is empty on every other system.
#![cfg(windows)]

use windows::Graphics::Capture::GraphicsCaptureSession;

/// Whether this Windows build offers Windows Graphics Capture.
pub fn is_capture_supported() -> bool {
    GraphicsCaptureSession::IsSupported().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    #[test]
    fn capture_support_can_be_queried() {
        // The answer depends on the machine; the call itself must not fail.
        let _ = super::is_capture_supported();
    }
}
