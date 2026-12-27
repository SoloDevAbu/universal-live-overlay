//! The keyboard layout, for global shortcuts.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MAPVK_VSC_TO_VK, MapVirtualKeyExW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// The virtual key that the physical key with `scan_code` produces in the
/// keyboard layout of the window the user is typing in, or 0 when the layout
/// has none. A hotkey is registered by virtual key, and which physical key
/// that is depends on the layout: the key right of T is Y on a US keyboard
/// and Z on a German one.
pub fn virtual_key_for_scan_code(scan_code: u32) -> u32 {
    // SAFETY: plain queries without pointers we own; a null window gives
    // thread 0, which means the calling thread's layout.
    unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        MapVirtualKeyExW(scan_code, MAPVK_VSC_TO_VK, Some(GetKeyboardLayout(thread)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_that_no_layout_moves_map_to_themselves() {
        // Scan codes of Space, Enter and F1, and their virtual keys.
        assert_eq!(virtual_key_for_scan_code(0x39), 0x20);
        assert_eq!(virtual_key_for_scan_code(0x1C), 0x0D);
        assert_eq!(virtual_key_for_scan_code(0x3B), 0x70);
        // The Q position holds a letter in every layout.
        assert!((0x41..=0x5A).contains(&virtual_key_for_scan_code(0x10)));
    }
}
