//! Native macOS CoreGraphics (`CGEventTap`, `CGEventPost`, `CGDisplay`) input capture,
//! keycode/modifier translation, multi-monitor geometry, and AppKit overlay helpers.
//!
//! - Uses `CGDisplay` for multi-monitor bounds (in macOS logical points, matching `96 DPI` DIPs
//!   so mixed-DPI scaling with Windows `GetDpiForMonitor` stays 1:1).
//! - Uses `CGEventTap` (`HID` tap) on a dedicated thread to capture relative mouse deltas,
//!   buttons, scroll wheel, keyboard events, `FlagsChanged` modifiers, double-tap/hold trigger
//!   keys, and fail-safe panic rescue (`Ctrl+Option+Esc` / `Ctrl+Alt+Home`).
//! - Translates between Windows `VK_*` codes and Apple `CGKeyCode`s (`kVK_*`) with optional
//!   OS-native shortcut adaptation (`Ctrl <-> Command`, `Win <-> Control`, `Alt <-> Option`)
//!   so a keyboard behaves like Mac on macOS and like Windows on Windows.

use crate::edge::MonitorRect;
use crate::protocol::MouseBtn;
use crate::win_input::{CaptureControl, CapturedEvent, INJECTED_MARK, InputDriver, monotonic_ms};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

// =========================================================================
// Cross-OS Keycode & Modifier Translation (Windows VK <-> macOS CGKeyCode)
// =========================================================================

/// Translate a Windows Virtual-Key code (`VK_*`) to a macOS `CGKeyCode` (`kVK_*`).
///
/// When `adapt_shortcuts` is `true` (cross-OS Windows <-> macOS):
/// - `Ctrl` (`VK_LCONTROL`/`VK_RCONTROL`/`VK_CONTROL`) -> `Command` (`55`/`54`)
/// - `Win` (`VK_LWIN`/`VK_RWIN`) -> `Control` (`59`/`62`)
/// - `Alt` (`VK_LMENU`/`VK_RMENU`/`VK_MENU`) -> `Option` (`58`/`61`)
///
/// When `adapt_shortcuts` is `false` (physical key positions):
/// - `Ctrl` -> `Control` (`59`/`62`)
/// - `Win` -> `Command` (`55`/`54`)
/// - `Alt` -> `Option` (`58`/`61`)
pub fn vk_to_macos_keycode(vk: u16, extended: bool, adapt_shortcuts: bool) -> Option<u16> {
    match vk {
        // Modifiers
        0xA0 | 0x10 => Some(56), // VK_LSHIFT / VK_SHIFT -> kVK_Shift
        0xA1 => Some(60),        // VK_RSHIFT -> kVK_RightShift
        0xA2 | 0x11 => Some(if adapt_shortcuts { 55 } else { 59 }), // VK_LCONTROL / VK_CONTROL
        0xA3 => Some(if adapt_shortcuts { 54 } else { 62 }),        // VK_RCONTROL
        0x5B => Some(if adapt_shortcuts { 59 } else { 55 }),        // VK_LWIN
        0x5C => Some(if adapt_shortcuts { 62 } else { 54 }),        // VK_RWIN
        0xA4 | 0x12 => Some(58), // VK_LMENU / VK_MENU -> kVK_Option
        0xA5 => Some(61),        // VK_RMENU -> kVK_RightOption
        0x14 => Some(57),        // VK_CAPITAL -> kVK_CapsLock

        // Letters (ANSI layout)
        0x41 => Some(0),  // A
        0x53 => Some(1),  // S
        0x44 => Some(2),  // D
        0x46 => Some(3),  // F
        0x48 => Some(4),  // H
        0x47 => Some(5),  // G
        0x5A => Some(6),  // Z
        0x58 => Some(7),  // X
        0x43 => Some(8),  // C
        0x56 => Some(9),  // V
        0x42 => Some(11), // B
        0x51 => Some(12), // Q
        0x57 => Some(13), // W
        0x45 => Some(14), // E
        0x52 => Some(15), // R
        0x59 => Some(16), // Y
        0x54 => Some(17), // T
        0x4F => Some(31), // O
        0x55 => Some(32), // U
        0x49 => Some(34), // I
        0x50 => Some(35), // P
        0x4C => Some(37), // L
        0x4A => Some(38), // J
        0x4B => Some(40), // K
        0x4E => Some(45), // N
        0x4D => Some(46), // M

        // Top-row digits
        0x31 => Some(18), // 1
        0x32 => Some(19), // 2
        0x33 => Some(20), // 3
        0x34 => Some(21), // 4
        0x35 => Some(23), // 5
        0x36 => Some(22), // 6
        0x37 => Some(26), // 7
        0x38 => Some(28), // 8
        0x39 => Some(25), // 9
        0x30 => Some(29), // 0

        // Punctuation & OEM keys
        0xBB => Some(24), // VK_OEM_PLUS (= / +) -> kVK_ANSI_Equal
        0xBD => Some(27), // VK_OEM_MINUS (- / _) -> kVK_ANSI_Minus
        0xDD => Some(30), // VK_OEM_6 (] / }) -> kVK_ANSI_RightBracket
        0xDB => Some(33), // VK_OEM_4 ([ / {) -> kVK_ANSI_LeftBracket
        0xDE => Some(39), // VK_OEM_7 (' / ") -> kVK_ANSI_Quote
        0xBA => Some(41), // VK_OEM_1 (; / :) -> kVK_ANSI_Semicolon
        0xDC => Some(42), // VK_OEM_5 (\ / |) -> kVK_ANSI_Backslash
        0xBC => Some(43), // VK_OEM_COMMA (, / <) -> kVK_ANSI_Comma
        0xBF => Some(44), // VK_OEM_2 (/ / ?) -> kVK_ANSI_Slash
        0xBE => Some(47), // VK_OEM_PERIOD (. / >) -> kVK_ANSI_Period
        0xC0 => Some(50), // VK_OEM_3 (` / ~) -> kVK_ANSI_Grave
        0xE2 => Some(10), // VK_OEM_102 -> kVK_ISO_Section

        // Editing & whitespace
        0x0D => Some(if extended { 76 } else { 36 }), // Return / Numpad Enter
        0x09 => Some(48),                             // Tab
        0x20 => Some(49),                             // Space
        0x08 => Some(51),                             // Backspace -> kVK_Delete
        0x1B => Some(53),                             // Escape
        0x2E => Some(117),                            // Delete -> kVK_ForwardDelete
        0x2D => Some(114),                            // Insert -> kVK_Help

        // Navigation
        0x24 => Some(115), // Home
        0x21 => Some(116), // Page Up
        0x23 => Some(119), // End
        0x22 => Some(121), // Page Down
        0x25 => Some(123), // Left Arrow
        0x27 => Some(124), // Right Arrow
        0x28 => Some(125), // Down Arrow
        0x26 => Some(126), // Up Arrow

        // Function keys
        0x70 => Some(122), // F1
        0x71 => Some(120), // F2
        0x72 => Some(99),  // F3
        0x73 => Some(118), // F4
        0x74 => Some(96),  // F5
        0x75 => Some(97),  // F6
        0x76 => Some(98),  // F7
        0x77 => Some(100), // F8
        0x78 => Some(101), // F9
        0x79 => Some(109), // F10
        0x7A => Some(103), // F11
        0x7B => Some(111), // F12
        0x7C => Some(105), // F13
        0x7D => Some(107), // F14
        0x7E => Some(113), // F15
        0x7F => Some(106), // F16
        0x80 => Some(64),  // F17
        0x81 => Some(79),  // F18
        0x82 => Some(80),  // F19
        0x83 => Some(90),  // F20

        // Numpad
        0x6E => Some(65), // Decimal
        0x6A => Some(67), // Multiply
        0x6B => Some(69), // Add
        0x90 => Some(71), // NumLock -> KeypadClear
        0x6F => Some(75), // Divide
        0x6D => Some(78), // Subtract
        0x60 => Some(82), // Numpad 0
        0x61 => Some(83), // Numpad 1
        0x62 => Some(84), // Numpad 2
        0x63 => Some(85), // Numpad 3
        0x64 => Some(86), // Numpad 4
        0x65 => Some(87), // Numpad 5
        0x66 => Some(88), // Numpad 6
        0x67 => Some(89), // Numpad 7
        0x68 => Some(91), // Numpad 8
        0x69 => Some(92), // Numpad 9

        // Context / Volume
        0x5D => Some(110), // VK_APPS (Menu)
        0xAD => Some(74),  // VK_VOLUME_MUTE
        0xAF => Some(72),  // VK_VOLUME_UP
        0xAE => Some(73),  // VK_VOLUME_DOWN

        _ => None,
    }
}

/// Translate a macOS `CGKeyCode` (`kVK_*`) to `(vk, scan, extended)` for sending to Windows (or another peer).
///
/// When `adapt_shortcuts` is `true`:
/// - `Command` (`55`/`54`) -> `VK_LCONTROL` / `VK_RCONTROL` (`0xA2` / `0xA3`)
/// - `Control` (`59`/`62`) -> `VK_LWIN` / `VK_RWIN` (`0x5B` / `0x5C`)
/// - `Option` (`58`/`61`) -> `VK_LMENU` / `VK_RMENU` (`0xA4` / `0xA5`)
pub fn macos_keycode_to_vk(kc: u16, adapt_shortcuts: bool) -> Option<(u16, u16, bool)> {
    let out = match kc {
        // Modifiers
        56 => (0xA0, 0x2A, false), // kVK_Shift -> VK_LSHIFT
        60 => (0xA1, 0x36, false), // kVK_RightShift -> VK_RSHIFT
        55 => {
            if adapt_shortcuts {
                (0xA2, 0x1D, false) // Cmd -> VK_LCONTROL
            } else {
                (0x5B, 0x5B, true) // Cmd -> VK_LWIN
            }
        }
        54 => {
            if adapt_shortcuts {
                (0xA3, 0x1D, true) // Right Cmd -> VK_RCONTROL
            } else {
                (0x5C, 0x5C, true) // Right Cmd -> VK_RWIN
            }
        }
        59 => {
            if adapt_shortcuts {
                (0x5B, 0x5B, true) // Ctrl -> VK_LWIN
            } else {
                (0xA2, 0x1D, false) // Ctrl -> VK_LCONTROL
            }
        }
        62 => {
            if adapt_shortcuts {
                (0x5C, 0x5C, true) // Right Ctrl -> VK_RWIN
            } else {
                (0xA3, 0x1D, true) // Right Ctrl -> VK_RCONTROL
            }
        }
        58 => (0xA4, 0x38, false), // kVK_Option -> VK_LMENU
        61 => (0xA5, 0x38, true),  // kVK_RightOption -> VK_RMENU
        57 => (0x14, 0x3A, false), // kVK_CapsLock -> VK_CAPITAL

        // Letters
        0 => (0x41, 0x1E, false),  // A
        1 => (0x53, 0x1F, false),  // S
        2 => (0x44, 0x20, false),  // D
        3 => (0x46, 0x21, false),  // F
        4 => (0x48, 0x23, false),  // H
        5 => (0x47, 0x22, false),  // G
        6 => (0x5A, 0x2C, false),  // Z
        7 => (0x58, 0x2D, false),  // X
        8 => (0x43, 0x2E, false),  // C
        9 => (0x56, 0x2F, false),  // V
        10 => (0xE2, 0x56, false), // ISO Section -> VK_OEM_102
        11 => (0x42, 0x30, false), // B
        12 => (0x51, 0x10, false), // Q
        13 => (0x57, 0x11, false), // W
        14 => (0x45, 0x12, false), // E
        15 => (0x52, 0x13, false), // R
        16 => (0x59, 0x15, false), // Y
        17 => (0x54, 0x14, false), // T
        31 => (0x4F, 0x18, false), // O
        32 => (0x55, 0x16, false), // U
        34 => (0x49, 0x17, false), // I
        35 => (0x50, 0x19, false), // P
        37 => (0x4C, 0x26, false), // L
        38 => (0x4A, 0x24, false), // J
        40 => (0x4B, 0x25, false), // K
        45 => (0x4E, 0x31, false), // N
        46 => (0x4D, 0x32, false), // M

        // Digits
        18 => (0x31, 0x02, false), // 1
        19 => (0x32, 0x03, false), // 2
        20 => (0x33, 0x04, false), // 3
        21 => (0x34, 0x05, false), // 4
        23 => (0x35, 0x06, false), // 5
        22 => (0x36, 0x07, false), // 6
        26 => (0x37, 0x08, false), // 7
        28 => (0x38, 0x09, false), // 8
        25 => (0x39, 0x0A, false), // 9
        29 => (0x30, 0x0B, false), // 0

        // Punctuation
        24 => (0xBB, 0x0D, false), // =
        27 => (0xBD, 0x0C, false), // -
        30 => (0xDD, 0x1B, false), // ]
        33 => (0xDB, 0x1A, false), // [
        39 => (0xDE, 0x28, false), // '
        41 => (0xBA, 0x27, false), // ;
        42 => (0xDC, 0x2B, false), // \
        43 => (0xBC, 0x33, false), // ,
        44 => (0xBF, 0x35, false), // /
        47 => (0xBE, 0x34, false), // .
        50 => (0xC0, 0x29, false), // `

        // Whitespace / Editing
        36 => (0x0D, 0x1C, false), // Return
        76 => (0x0D, 0x1C, true),  // Numpad Enter
        48 => (0x09, 0x0F, false), // Tab
        49 => (0x20, 0x39, false), // Space
        51 => (0x08, 0x0E, false), // Backspace
        53 => (0x1B, 0x01, false), // Escape
        117 => (0x2E, 0x53, true), // Forward Delete -> VK_DELETE
        114 => (0x2D, 0x52, true), // Help/Insert -> VK_INSERT

        // Navigation
        115 => (0x24, 0x47, true), // Home
        116 => (0x21, 0x49, true), // Page Up
        119 => (0x23, 0x4F, true), // End
        121 => (0x22, 0x51, true), // Page Down
        123 => (0x25, 0x4B, true), // Left
        124 => (0x27, 0x4D, true), // Right
        125 => (0x28, 0x50, true), // Down
        126 => (0x26, 0x48, true), // Up

        // Function keys
        122 => (0x70, 0x3B, false), // F1
        120 => (0x71, 0x3C, false), // F2
        99 => (0x72, 0x3D, false),  // F3
        118 => (0x73, 0x3E, false), // F4
        96 => (0x74, 0x3F, false),  // F5
        97 => (0x75, 0x40, false),  // F6
        98 => (0x76, 0x41, false),  // F7
        100 => (0x77, 0x42, false), // F8
        101 => (0x78, 0x43, false), // F9
        109 => (0x79, 0x44, false), // F10
        103 => (0x7A, 0x57, false), // F11
        111 => (0x7B, 0x58, false), // F12
        105 => (0x7C, 0x64, false), // F13
        107 => (0x7D, 0x65, false), // F14
        113 => (0x7E, 0x66, false), // F15
        106 => (0x7F, 0x67, false), // F16
        64 => (0x80, 0x68, false),  // F17
        79 => (0x81, 0x69, false),  // F18
        80 => (0x82, 0x6A, false),  // F19
        90 => (0x83, 0x6B, false),  // F20

        // Numpad
        65 => (0x6E, 0x53, false), // Decimal
        67 => (0x6A, 0x37, false), // Multiply
        69 => (0x6B, 0x4E, false), // Add
        71 => (0x90, 0x45, false), // Clear / NumLock
        75 => (0x6F, 0x35, true),  // Divide
        78 => (0x6D, 0x4A, false), // Subtract
        82 => (0x60, 0x52, false), // 0
        83 => (0x61, 0x4F, false), // 1
        84 => (0x62, 0x50, false), // 2
        85 => (0x63, 0x51, false), // 3
        86 => (0x64, 0x4B, false), // 4
        87 => (0x65, 0x4C, false), // 5
        88 => (0x66, 0x4D, false), // 6
        89 => (0x67, 0x47, false), // 7
        91 => (0x68, 0x48, false), // 8
        92 => (0x69, 0x49, false), // 9

        // Context / Volume
        110 => (0x5D, 0x5D, true), // Menu
        74 => (0xAD, 0x20, true),  // Mute
        72 => (0xAF, 0x30, true),  // Vol Up
        73 => (0xAE, 0x2E, true),  // Vol Down

        _ => return None,
    };
    Some(out)
}

/// Physical keycode for checking configured trigger keys (`Right Ctrl`, `Right Option`, `Right Command`, `Right Shift`)
/// regardless of whether shortcut adaptation is enabled for normal typing.
pub fn macos_keycode_matches_trigger(kc: u16, trigger_vk: u16) -> bool {
    match trigger_vk {
        0xA3 => kc == 62, // Right Ctrl
        0xA5 => kc == 61, // Right Option
        0x5C => kc == 54, // Right Command
        0xA1 => kc == 60, // Right Shift
        _ => false,
    }
}

// =========================================================================
// Native macOS CoreGraphics FFI & MacDriver
// =========================================================================

#[cfg(target_os = "macos")]
mod mac_ffi {
    use std::ffi::c_void;

    pub type CGEventRef = *mut c_void;
    pub type CGEventSourceRef = *mut c_void;
    pub type CFMachPortRef = *mut c_void;
    pub type CFRunLoopSourceRef = *mut c_void;
    pub type CFRunLoopRef = *mut c_void;
    pub type CFStringRef = *const c_void;
    pub type CFDictionaryRef = *const c_void;
    pub type CFArrayRef = *const c_void;
    pub type CGEventTapProxy = *mut c_void;

    pub type CGDirectDisplayID = u32;
    pub type CGKeyCode = u16;
    pub type CGEventFlags = u64;

    pub const K_CG_EVENT_SOURCE_STATE_PRIVATE: i32 = -1;
    pub const K_CG_HID_EVENT_TAP: u32 = 0;
    pub const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    pub const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;

    pub const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
    pub const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
    pub const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
    pub const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
    pub const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
    pub const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
    pub const K_CG_EVENT_RIGHT_MOUSE_DRAGGED: u32 = 7;
    pub const K_CG_EVENT_KEY_DOWN: u32 = 10;
    pub const K_CG_EVENT_KEY_UP: u32 = 11;
    pub const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
    pub const K_CG_EVENT_SCROLL_WHEEL: u32 = 22;
    pub const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
    pub const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
    pub const K_CG_EVENT_OTHER_MOUSE_DRAGGED: u32 = 27;
    pub const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
    pub const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

    pub const K_CG_MOUSE_EVENT_BUTTON_NUMBER: u32 = 3;
    pub const K_CG_MOUSE_EVENT_DELTA_X: u32 = 4;
    pub const K_CG_MOUSE_EVENT_DELTA_Y: u32 = 5;
    pub const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
    pub const K_CG_SCROLL_WHEEL_EVENT_DELTA_AXIS_1: u32 = 11;
    pub const K_CG_SCROLL_WHEEL_EVENT_DELTA_AXIS_2: u32 = 12;
    pub const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;

    pub const K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT: u64 = 0x0001_0000;
    pub const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
    pub const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
    pub const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
    pub const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

    pub const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
    pub const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
    pub const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;

    pub const K_CG_SCROLL_EVENT_UNIT_PIXEL: u32 = 0;

    pub type CGEventTapCallBack = unsafe extern "C" fn(
        proxy: CGEventTapProxy,
        ev_type: u32,
        event: CGEventRef,
        user_info: *mut c_void,
    ) -> CGEventRef;

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct CGPoint {
        pub x: f64,
        pub y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct CGSize {
        pub width: f64,
        pub height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct CGRect {
        pub origin: CGPoint,
        pub size: CGSize,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        pub fn CGMainDisplayID() -> CGDirectDisplayID;
        pub fn CGGetActiveDisplayList(
            max_displays: u32,
            active_displays: *mut CGDirectDisplayID,
            display_count: *mut u32,
        ) -> i32;
        pub fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
        pub fn CGWarpMouseCursorPosition(new_cursor_position: CGPoint) -> i32;
        pub fn CGAssociateMouseAndMouseCursorPosition(connected: bool) -> i32;

        pub fn CGEventSourceCreate(state_id: i32) -> CGEventSourceRef;
        pub fn CGEventSourceSetUserData(source: CGEventSourceRef, user_data: i64);

        pub fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
        pub fn CGEventCreateKeyboardEvent(
            source: CGEventSourceRef,
            virtual_key: CGKeyCode,
            key_down: bool,
        ) -> CGEventRef;
        pub fn CGEventCreateMouseEvent(
            source: CGEventSourceRef,
            mouse_type: u32,
            mouse_cursor_position: CGPoint,
            mouse_button: u32,
        ) -> CGEventRef;
        pub fn CGEventCreateScrollWheelEvent2(
            source: CGEventSourceRef,
            units: u32,
            wheel_count: u32,
            wheel1: i32,
            wheel2: i32,
            wheel3: i32,
        ) -> CGEventRef;

        pub fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
        pub fn CGEventGetFlags(event: CGEventRef) -> CGEventFlags;
        pub fn CGEventSetFlags(event: CGEventRef, flags: CGEventFlags);
        pub fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
        pub fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
        pub fn CGEventPost(tap: u32, event: CGEventRef);

        pub fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: u64,
            callback: CGEventTapCallBack,
            user_info: *mut c_void,
        ) -> CFMachPortRef;
        pub fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub static kCFRunLoopCommonModes: CFStringRef;
        pub fn CFRelease(cf: *const c_void);
        pub fn CFMachPortCreateRunLoopSource(
            allocator: *const c_void,
            port: CFMachPortRef,
            order: isize,
        ) -> CFRunLoopSourceRef;
        pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        pub fn CFRunLoopAddSource(
            rl: CFRunLoopRef,
            source: CFRunLoopSourceRef,
            mode: CFStringRef,
        );
        pub fn CFRunLoopRun();
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        pub fn AXIsProcessTrusted() -> bool;
        pub fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    }

    #[allow(dead_code)]
    pub unsafe fn cf_array_is_null(a: CFArrayRef) -> bool {
        a.is_null()
    }
}

#[cfg(target_os = "macos")]
pub fn is_accessibility_trusted() -> bool {
    unsafe { mac_ffi::AXIsProcessTrusted() }
}

#[cfg(not(target_os = "macos"))]
pub fn is_accessibility_trusted() -> bool {
    true
}

#[cfg(target_os = "macos")]
pub fn prompt_accessibility_permission() -> bool {
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::string::CFString;
    let key = CFString::new("AXTrustedCheckOptionPrompt");
    let val = CFBoolean::true_value();
    let dict = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), val.as_CFType())]);
    unsafe { mac_ffi::AXIsProcessTrustedWithOptions(dict.as_concrete_TypeRef() as *const _) }
}

#[cfg(target_os = "macos")]
pub fn open_accessibility_settings() {
    let _ = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .spawn();
}

#[cfg(not(target_os = "macos"))]
pub fn open_accessibility_settings() {}

#[cfg(target_os = "macos")]
pub fn enumerate_monitors_mac() -> Vec<MonitorRect> {
    use mac_ffi::*;
    let main_id = unsafe { CGMainDisplayID() };
    let mut ids = [0 as CGDirectDisplayID; 16];
    let mut count: u32 = 0;
    let rc = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if rc != 0 || count == 0 {
        return vec![MonitorRect::primary_fallback()];
    }
    let mut raw: Vec<(bool, MonitorRect)> = Vec::new();
    for &id in &ids[..(count as usize).min(ids.len())] {
        let b = unsafe { CGDisplayBounds(id) };
        let rect = MonitorRect {
            x: b.origin.x.round() as i32,
            y: b.origin.y.round() as i32,
            width: b.size.width.round().max(1.0) as i32,
            height: b.size.height.round().max(1.0) as i32,
        };
        raw.push((id == main_id, rect));
    }
    raw.sort_by_key(|(primary, r)| (!*primary, r.x, r.y));
    let out: Vec<MonitorRect> = raw.into_iter().map(|(_, r)| r).collect();
    if out.is_empty() {
        vec![MonitorRect::primary_fallback()]
    } else {
        out
    }
}

#[cfg(not(target_os = "macos"))]
#[allow(dead_code)]
pub fn enumerate_monitors_mac() -> Vec<MonitorRect> {
    vec![MonitorRect::primary_fallback()]
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct MacHeldState {
    keys: HashSet<(u16, u16, bool)>,
    buttons: HashSet<MouseBtn>,
    mod_flags: u64,
    caps_lock: bool,
    cached_monitors: Vec<MonitorRect>,
    monitors_at: Option<std::time::Instant>,
}

#[cfg(target_os = "macos")]
pub struct MacDriver {
    held: Mutex<MacHeldState>,
    ctl: Arc<CaptureControl>,
}

#[cfg(target_os = "macos")]
impl MacDriver {
    pub fn new(ctl: Arc<CaptureControl>) -> Self {
        Self {
            held: Mutex::new(MacHeldState::default()),
            ctl,
        }
    }

    fn update_modifier_flags(st: &mut MacHeldState, mac_kc: u16, down: bool) {
        use mac_ffi::*;
        let mask = match mac_kc {
            56 | 60 => K_CG_EVENT_FLAG_MASK_SHIFT,
            59 | 62 => K_CG_EVENT_FLAG_MASK_CONTROL,
            58 | 61 => K_CG_EVENT_FLAG_MASK_ALTERNATE,
            55 | 54 => K_CG_EVENT_FLAG_MASK_COMMAND,
            57 => {
                if down {
                    st.caps_lock = !st.caps_lock;
                }
                if st.caps_lock {
                    st.mod_flags |= K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT;
                } else {
                    st.mod_flags &= !K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT;
                }
                return;
            }
            _ => return,
        };
        if down {
            st.mod_flags |= mask;
        } else {
            st.mod_flags &= !mask;
        }
    }

    fn make_source() -> mac_ffi::CGEventSourceRef {
        unsafe {
            let src = mac_ffi::CGEventSourceCreate(mac_ffi::K_CG_EVENT_SOURCE_STATE_PRIVATE);
            if !src.is_null() {
                mac_ffi::CGEventSourceSetUserData(src, INJECTED_MARK as i64);
            }
            src
        }
    }

    fn post_event(ev: mac_ffi::CGEventRef, flags: u64) {
        if ev.is_null() {
            return;
        }
        unsafe {
            mac_ffi::CGEventSetIntegerValueField(
                ev,
                mac_ffi::K_CG_EVENT_SOURCE_USER_DATA,
                INJECTED_MARK as i64,
            );
            mac_ffi::CGEventSetFlags(ev, flags);
            mac_ffi::CGEventPost(mac_ffi::K_CG_HID_EVENT_TAP, ev);
            mac_ffi::CFRelease(ev);
        }
    }
}

#[cfg(target_os = "macos")]
impl InputDriver for MacDriver {
    fn monitors(&self) -> Vec<MonitorRect> {
        enumerate_monitors_mac()
    }

    fn cursor_pos(&self) -> (i32, i32) {
        unsafe {
            let ev = mac_ffi::CGEventCreate(std::ptr::null_mut());
            if ev.is_null() {
                return (0, 0);
            }
            let pt = mac_ffi::CGEventGetLocation(ev);
            mac_ffi::CFRelease(ev);
            (pt.x.round() as i32, pt.y.round() as i32)
        }
    }

    fn cursor_dpi(&self) -> u32 {
        // macOS CoreGraphics coordinates are in logical points (~96 DPI DIPs),
        // so returning 96 gives exact 1:1 physical visual movement with Windows GetDpiForMonitor.
        96
    }

    fn set_cursor_pos(&self, x: i32, y: i32) {
        unsafe {
            let _ = mac_ffi::CGAssociateMouseAndMouseCursorPosition(true);
            let _ = mac_ffi::CGWarpMouseCursorPosition(mac_ffi::CGPoint {
                x: x as f64,
                y: y as f64,
            });
        }
    }

    fn is_fullscreen_active(&self, _monitors: &[MonitorRect]) -> bool {
        false
    }

    fn inject_key(&self, vk: u16, scan: u16, extended: bool, down: bool) {
        let adapt = self.ctl.adapt_os_shortcuts.load(Ordering::Relaxed);
        let Some(mac_kc) = vk_to_macos_keycode(vk, extended, adapt) else {
            return;
        };
        let flags = {
            let mut st = self.held.lock().unwrap();
            if down {
                st.keys.insert((vk, scan, extended));
            } else {
                st.keys.retain(|&(k, _, _)| k != vk);
            }
            Self::update_modifier_flags(&mut st, mac_kc, down);
            st.mod_flags
        };
        let is_modifier = matches!(mac_kc, 54 | 55 | 56 | 57 | 58 | 59 | 60 | 61 | 62);
        unsafe {
            let src = Self::make_source();
            let ev = mac_ffi::CGEventCreateKeyboardEvent(src, mac_kc, down);
            if !ev.is_null() {
                // Ensure modifier FlagsChanged behavior matches macOS expectations
                if is_modifier {
                    mac_ffi::CGEventSetIntegerValueField(
                        ev,
                        mac_ffi::K_CG_KEYBOARD_EVENT_KEYCODE,
                        mac_kc as i64,
                    );
                }
                Self::post_event(ev, flags);
            }
            if !src.is_null() {
                mac_ffi::CFRelease(src);
            }
        }
    }

    fn inject_mouse_move(&self, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        let cur = self.cursor_pos();
        let (target, ev_type, btn, flags) = {
            let mut st = self.held.lock().unwrap();
            let stale = st
                .monitors_at
                .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(1500));
            if stale || st.cached_monitors.is_empty() {
                st.cached_monitors = enumerate_monitors_mac();
                st.monitors_at = Some(std::time::Instant::now());
            }
            let target = crate::edge::step_cursor_across_monitors(&st.cached_monitors, cur, dx, dy);
            let (ev_type, btn) = if st.buttons.contains(&MouseBtn::Left) {
                (
                    mac_ffi::K_CG_EVENT_LEFT_MOUSE_DRAGGED,
                    mac_ffi::K_CG_MOUSE_BUTTON_LEFT,
                )
            } else if st.buttons.contains(&MouseBtn::Right) {
                (
                    mac_ffi::K_CG_EVENT_RIGHT_MOUSE_DRAGGED,
                    mac_ffi::K_CG_MOUSE_BUTTON_RIGHT,
                )
            } else if st.buttons.contains(&MouseBtn::Middle)
                || st.buttons.contains(&MouseBtn::Back)
                || st.buttons.contains(&MouseBtn::Forward)
            {
                (
                    mac_ffi::K_CG_EVENT_OTHER_MOUSE_DRAGGED,
                    mac_ffi::K_CG_MOUSE_BUTTON_CENTER,
                )
            } else {
                (
                    mac_ffi::K_CG_EVENT_MOUSE_MOVED,
                    mac_ffi::K_CG_MOUSE_BUTTON_LEFT,
                )
            };
            (target, ev_type, btn, st.mod_flags)
        };
        unsafe {
            let src = Self::make_source();
            let ev = mac_ffi::CGEventCreateMouseEvent(
                src,
                ev_type,
                mac_ffi::CGPoint {
                    x: target.0 as f64,
                    y: target.1 as f64,
                },
                btn,
            );
            if !ev.is_null() {
                mac_ffi::CGEventSetIntegerValueField(
                    ev,
                    mac_ffi::K_CG_MOUSE_EVENT_DELTA_X,
                    (target.0 - cur.0) as i64,
                );
                mac_ffi::CGEventSetIntegerValueField(
                    ev,
                    mac_ffi::K_CG_MOUSE_EVENT_DELTA_Y,
                    (target.1 - cur.1) as i64,
                );
                Self::post_event(ev, flags);
            }
            if !src.is_null() {
                mac_ffi::CFRelease(src);
            }
        }
    }

    fn inject_mouse_button(&self, button: MouseBtn, down: bool) {
        let flags = {
            let mut st = self.held.lock().unwrap();
            if down {
                st.buttons.insert(button);
            } else {
                st.buttons.remove(&button);
            }
            st.mod_flags
        };
        let pos = self.cursor_pos();
        let (ev_type, cg_btn, extra_btn_num) = match (button, down) {
            (MouseBtn::Left, true) => (
                mac_ffi::K_CG_EVENT_LEFT_MOUSE_DOWN,
                mac_ffi::K_CG_MOUSE_BUTTON_LEFT,
                0i64,
            ),
            (MouseBtn::Left, false) => (
                mac_ffi::K_CG_EVENT_LEFT_MOUSE_UP,
                mac_ffi::K_CG_MOUSE_BUTTON_LEFT,
                0i64,
            ),
            (MouseBtn::Right, true) => (
                mac_ffi::K_CG_EVENT_RIGHT_MOUSE_DOWN,
                mac_ffi::K_CG_MOUSE_BUTTON_RIGHT,
                1i64,
            ),
            (MouseBtn::Right, false) => (
                mac_ffi::K_CG_EVENT_RIGHT_MOUSE_UP,
                mac_ffi::K_CG_MOUSE_BUTTON_RIGHT,
                1i64,
            ),
            (MouseBtn::Middle, true) => (
                mac_ffi::K_CG_EVENT_OTHER_MOUSE_DOWN,
                mac_ffi::K_CG_MOUSE_BUTTON_CENTER,
                2i64,
            ),
            (MouseBtn::Middle, false) => (
                mac_ffi::K_CG_EVENT_OTHER_MOUSE_UP,
                mac_ffi::K_CG_MOUSE_BUTTON_CENTER,
                2i64,
            ),
            (MouseBtn::Back, true) => (mac_ffi::K_CG_EVENT_OTHER_MOUSE_DOWN, 3, 3i64),
            (MouseBtn::Back, false) => (mac_ffi::K_CG_EVENT_OTHER_MOUSE_UP, 3, 3i64),
            (MouseBtn::Forward, true) => (mac_ffi::K_CG_EVENT_OTHER_MOUSE_DOWN, 4, 4i64),
            (MouseBtn::Forward, false) => (mac_ffi::K_CG_EVENT_OTHER_MOUSE_UP, 4, 4i64),
        };
        unsafe {
            let src = Self::make_source();
            let ev = mac_ffi::CGEventCreateMouseEvent(
                src,
                ev_type,
                mac_ffi::CGPoint {
                    x: pos.0 as f64,
                    y: pos.1 as f64,
                },
                cg_btn,
            );
            if !ev.is_null() {
                if extra_btn_num >= 2 {
                    mac_ffi::CGEventSetIntegerValueField(
                        ev,
                        mac_ffi::K_CG_MOUSE_EVENT_BUTTON_NUMBER,
                        extra_btn_num,
                    );
                }
                Self::post_event(ev, flags);
            }
            if !src.is_null() {
                mac_ffi::CFRelease(src);
            }
        }
    }

    fn inject_mouse_wheel(&self, horizontal: bool, delta: i32) {
        if delta == 0 {
            return;
        }
        let flags = self.held.lock().unwrap().mod_flags;
        // Windows sends ±120 per wheel detent; convert to smooth pixel scroll on macOS.
        let px_step = ((delta as f32) / 3.5).round() as i32;
        let px_step = if px_step == 0 { delta.signum() * 4 } else { px_step };
        let (w1, w2) = if horizontal { (0, -px_step) } else { (px_step, 0) };
        unsafe {
            let src = Self::make_source();
            let ev = mac_ffi::CGEventCreateScrollWheelEvent2(
                src,
                mac_ffi::K_CG_SCROLL_EVENT_UNIT_PIXEL,
                2,
                w1,
                w2,
                0,
            );
            Self::post_event(ev, flags);
            if !src.is_null() {
                mac_ffi::CFRelease(src);
            }
        }
    }

    fn release_all_injected(&self) {
        let (keys, buttons) = {
            let mut st = self.held.lock().unwrap();
            let k: Vec<(u16, u16, bool)> = st.keys.drain().collect();
            let b: Vec<MouseBtn> = st.buttons.drain().collect();
            st.mod_flags = 0;
            (k, b)
        };
        for btn in buttons {
            self.inject_mouse_button(btn, false);
        }
        for (vk, scan, ext) in keys {
            self.inject_key(vk, scan, ext, false);
        }
    }
}

// =========================================================================
// macOS CGEventTap Capture Thread (Mouse Deltas, Buttons, Wheel, Keyboard)
// =========================================================================

#[cfg(target_os = "macos")]
struct MacTapContext {
    ctl: Arc<CaptureControl>,
    tx: Sender<CapturedEvent>,
    tap_port: std::sync::atomic::AtomicIsize,
    was_redirecting: AtomicBool,
    anchor_pt: Mutex<Option<(f64, f64)>>,
    trigger_down: AtomicBool,
    trigger_last_tap_ms: AtomicU64,
    swallow_trigger_up: AtomicBool,
    prev_mod_flags: AtomicU64,
}

#[cfg(target_os = "macos")]
static MAC_TAP_CTX: std::sync::OnceLock<MacTapContext> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
pub fn start_mac_capture_thread(
    ctl: Arc<CaptureControl>,
    tx: Sender<CapturedEvent>,
) -> Result<(), String> {
    use mac_ffi::*;
    use std::ffi::c_void;

    if !is_accessibility_trusted() {
        let _ = prompt_accessibility_permission();
    }

    let _ = MAC_TAP_CTX.set(MacTapContext {
        ctl,
        tx,
        tap_port: std::sync::atomic::AtomicIsize::new(0),
        was_redirecting: AtomicBool::new(false),
        anchor_pt: Mutex::new(None),
        trigger_down: AtomicBool::new(false),
        trigger_last_tap_ms: AtomicU64::new(0),
        swallow_trigger_up: AtomicBool::new(false),
        prev_mod_flags: AtomicU64::new(0),
    });

    unsafe extern "C" fn tap_callback(
        _proxy: CGEventTapProxy,
        ev_type: u32,
        event: CGEventRef,
        _user_info: *mut c_void,
    ) -> CGEventRef {
        unsafe {
            let Some(ctx) = MAC_TAP_CTX.get() else {
                return event;
            };
            if ev_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
                || ev_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
            {
                let p = ctx.tap_port.load(Ordering::Relaxed) as CFMachPortRef;
                if !p.is_null() {
                    CGEventTapEnable(p, true);
                }
                return event;
            }
            if event.is_null() {
                return event;
            }
            if CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA)
                == INJECTED_MARK as i64
            {
                return event;
            }

            let redirecting = ctx.ctl.is_redirecting_live();
            let was_redir = ctx.was_redirecting.swap(redirecting, Ordering::Relaxed);
            if redirecting && !was_redir {
                let loc = CGEventGetLocation(event);
                *ctx.anchor_pt.lock().unwrap() = Some((loc.x, loc.y));
                let _ = CGAssociateMouseAndMouseCursorPosition(false);
            } else if !redirecting && was_redir {
                let _ = CGAssociateMouseAndMouseCursorPosition(true);
                if let Some((ax, ay)) = ctx.anchor_pt.lock().unwrap().take() {
                    let _ = CGWarpMouseCursorPosition(CGPoint { x: ax, y: ay });
                }
            }

            match ev_type {
                K_CG_EVENT_MOUSE_MOVED
                | K_CG_EVENT_LEFT_MOUSE_DRAGGED
                | K_CG_EVENT_RIGHT_MOUSE_DRAGGED
                | K_CG_EVENT_OTHER_MOUSE_DRAGGED => {
                    let dx = CGEventGetIntegerValueField(event, K_CG_MOUSE_EVENT_DELTA_X) as i32;
                    let dy = CGEventGetIntegerValueField(event, K_CG_MOUSE_EVENT_DELTA_Y) as i32;
                    let active =
                        redirecting || ctx.ctl.has_active_peers.load(Ordering::Relaxed);
                    if active && !ctx.ctl.paused.load(Ordering::Relaxed) && (dx != 0 || dy != 0) {
                        let _ = ctx.tx.send(CapturedEvent::RawDelta { dx, dy });
                    }
                    if redirecting {
                        return std::ptr::null_mut();
                    }
                }
                K_CG_EVENT_LEFT_MOUSE_DOWN
                | K_CG_EVENT_LEFT_MOUSE_UP
                | K_CG_EVENT_RIGHT_MOUSE_DOWN
                | K_CG_EVENT_RIGHT_MOUSE_UP
                | K_CG_EVENT_OTHER_MOUSE_DOWN
                | K_CG_EVENT_OTHER_MOUSE_UP => {
                    let down = matches!(
                        ev_type,
                        K_CG_EVENT_LEFT_MOUSE_DOWN
                            | K_CG_EVENT_RIGHT_MOUSE_DOWN
                            | K_CG_EVENT_OTHER_MOUSE_DOWN
                    );
                    let btn = match ev_type {
                        K_CG_EVENT_LEFT_MOUSE_DOWN | K_CG_EVENT_LEFT_MOUSE_UP => MouseBtn::Left,
                        K_CG_EVENT_RIGHT_MOUSE_DOWN | K_CG_EVENT_RIGHT_MOUSE_UP => MouseBtn::Right,
                        _ => match CGEventGetIntegerValueField(event, K_CG_MOUSE_EVENT_BUTTON_NUMBER)
                        {
                            3 => MouseBtn::Back,
                            4 => MouseBtn::Forward,
                            _ => MouseBtn::Middle,
                        },
                    };
                    let bit = match btn {
                        MouseBtn::Left => 1 << 0,
                        MouseBtn::Right => 1 << 1,
                        MouseBtn::Middle => 1 << 2,
                        MouseBtn::Back => 1 << 3,
                        MouseBtn::Forward => 1 << 4,
                    };
                    if down {
                        ctx.ctl.held_buttons_mask.fetch_or(bit, Ordering::Relaxed);
                    } else {
                        ctx.ctl.held_buttons_mask.fetch_and(!bit, Ordering::Relaxed);
                    }
                    if redirecting {
                        let _ = ctx.tx.send(CapturedEvent::MouseButton { button: btn, down });
                        return std::ptr::null_mut();
                    } else if btn == MouseBtn::Left
                        && ctx.ctl.has_active_peers.load(Ordering::Relaxed)
                        && !ctx.ctl.paused.load(Ordering::Relaxed)
                    {
                        let loc = CGEventGetLocation(event);
                        let _ = ctx.tx.send(CapturedEvent::LocalLeftButton {
                            down,
                            x: loc.x.round() as i32,
                            y: loc.y.round() as i32,
                        });
                    }
                }
                K_CG_EVENT_SCROLL_WHEEL => {
                    if redirecting {
                        let dy = CGEventGetIntegerValueField(
                            event,
                            K_CG_SCROLL_WHEEL_EVENT_DELTA_AXIS_1,
                        ) as i32;
                        let dx = CGEventGetIntegerValueField(
                            event,
                            K_CG_SCROLL_WHEEL_EVENT_DELTA_AXIS_2,
                        ) as i32;
                        if dy != 0 {
                            let _ = ctx.tx.send(CapturedEvent::MouseWheel {
                                horizontal: false,
                                delta: dy * 40,
                            });
                        }
                        if dx != 0 {
                            let _ = ctx.tx.send(CapturedEvent::MouseWheel {
                                horizontal: true,
                                delta: -dx * 40,
                            });
                        }
                        return std::ptr::null_mut();
                    }
                }
                K_CG_EVENT_KEY_DOWN | K_CG_EVENT_KEY_UP | K_CG_EVENT_FLAGS_CHANGED => {
                    let kc =
                        CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) as u16;
                    let flags = CGEventGetFlags(event);
                    let prev_flags = ctx.prev_mod_flags.swap(flags, Ordering::Relaxed);

                    let down = if ev_type == K_CG_EVENT_KEY_DOWN {
                        true
                    } else if ev_type == K_CG_EVENT_KEY_UP {
                        false
                    } else {
                        let mask = match kc {
                            56 | 60 => K_CG_EVENT_FLAG_MASK_SHIFT,
                            59 | 62 => K_CG_EVENT_FLAG_MASK_CONTROL,
                            58 | 61 => K_CG_EVENT_FLAG_MASK_ALTERNATE,
                            55 | 54 => K_CG_EVENT_FLAG_MASK_COMMAND,
                            57 => K_CG_EVENT_FLAG_MASK_ALPHA_SHIFT,
                            _ => 0,
                        };
                        if mask == 0 {
                            (flags & !prev_flags) != 0
                        } else {
                            (flags & mask) != 0
                        }
                    };

                    // Fail-safe local panic rescue: Ctrl+Option+Esc or Ctrl+Option+Home
                    if down
                        && (kc == 53 || kc == 115)
                        && (flags & K_CG_EVENT_FLAG_MASK_CONTROL) != 0
                        && (flags & K_CG_EVENT_FLAG_MASK_ALTERNATE) != 0
                    {
                        ctx.ctl.set_redirecting(false);
                        let _ = CGAssociateMouseAndMouseCursorPosition(true);
                        let _ = ctx.tx.send(CapturedEvent::PanicHome);
                        return std::ptr::null_mut();
                    }

                    // Trigger shortcut (Double-Tap or Hold)
                    if ctx.ctl.shortcut_enabled.load(Ordering::Relaxed)
                        && !ctx.ctl.paused.load(Ordering::Relaxed)
                        && macos_keycode_matches_trigger(kc, ctx.ctl.trigger_vk.load(Ordering::Relaxed))
                    {
                        let style = ctx.ctl.trigger_style.load(Ordering::Relaxed);
                        if style == 1 {
                            let was = ctx.trigger_down.swap(down, Ordering::Relaxed);
                            if down != was {
                                let _ = ctx.tx.send(CapturedEvent::TriggerHold(down));
                            }
                            return std::ptr::null_mut();
                        } else {
                            let was_down = ctx.trigger_down.swap(down, Ordering::Relaxed);
                            if down && !was_down {
                                let now = monotonic_ms();
                                let prev = ctx.trigger_last_tap_ms.swap(now, Ordering::Relaxed);
                                let win_ms = ctx.ctl.double_tap_ms.load(Ordering::Relaxed) as u64;
                                if prev > 0 && now.saturating_sub(prev) <= win_ms {
                                    ctx.trigger_last_tap_ms.store(0, Ordering::Relaxed);
                                    ctx.swallow_trigger_up.store(true, Ordering::Relaxed);
                                    let _ = ctx.tx.send(CapturedEvent::TriggerToggle);
                                    return std::ptr::null_mut();
                                }
                            } else if !down && ctx.swallow_trigger_up.swap(false, Ordering::Relaxed)
                            {
                                return std::ptr::null_mut();
                            }
                            if redirecting {
                                return std::ptr::null_mut();
                            }
                        }
                    }

                    if redirecting {
                        let adapt = ctx.ctl.adapt_os_shortcuts.load(Ordering::Relaxed);
                        if let Some((vk, scan, extended)) = macos_keycode_to_vk(kc, adapt) {
                            if kc == 57 {
                                // macOS CapsLock fires one FlagsChanged per toggle; pulse press+release for Windows.
                                let _ = ctx.tx.send(CapturedEvent::Key {
                                    vk,
                                    scan,
                                    extended,
                                    down: true,
                                });
                                let _ = ctx.tx.send(CapturedEvent::Key {
                                    vk,
                                    scan,
                                    extended,
                                    down: false,
                                });
                            } else {
                                let _ = ctx.tx.send(CapturedEvent::Key {
                                    vk,
                                    scan,
                                    extended,
                                    down,
                                });
                            }
                        }
                        return std::ptr::null_mut();
                    }
                }
                _ => {}
            }
            event
        }
    }

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("winglide-mac-tap".into())
        .spawn(move || unsafe {
            let mask: u64 = (1 << K_CG_EVENT_LEFT_MOUSE_DOWN)
                | (1 << K_CG_EVENT_LEFT_MOUSE_UP)
                | (1 << K_CG_EVENT_RIGHT_MOUSE_DOWN)
                | (1 << K_CG_EVENT_RIGHT_MOUSE_UP)
                | (1 << K_CG_EVENT_MOUSE_MOVED)
                | (1 << K_CG_EVENT_LEFT_MOUSE_DRAGGED)
                | (1 << K_CG_EVENT_RIGHT_MOUSE_DRAGGED)
                | (1 << K_CG_EVENT_KEY_DOWN)
                | (1 << K_CG_EVENT_KEY_UP)
                | (1 << K_CG_EVENT_FLAGS_CHANGED)
                | (1 << K_CG_EVENT_SCROLL_WHEEL)
                | (1 << K_CG_EVENT_OTHER_MOUSE_DOWN)
                | (1 << K_CG_EVENT_OTHER_MOUSE_UP)
                | (1 << K_CG_EVENT_OTHER_MOUSE_DRAGGED);

            let tap = CGEventTapCreate(
                K_CG_HID_EVENT_TAP,
                K_CG_HEAD_INSERT_EVENT_TAP,
                K_CG_EVENT_TAP_OPTION_DEFAULT,
                mask,
                tap_callback,
                std::ptr::null_mut(),
            );
            if tap.is_null() {
                let _ = ready_tx.send(Err(
                    "macOS CGEventTap could not start — grant Accessibility permission in System Settings -> Privacy & Security -> Accessibility".into(),
                ));
                return;
            }
            if let Some(ctx) = MAC_TAP_CTX.get() {
                ctx.tap_port.store(tap as isize, Ordering::Relaxed);
            }
            let src = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
            if src.is_null() {
                CFRelease(tap);
                let _ = ready_tx.send(Err("Failed to create CFRunLoopSource for CGEventTap".into()));
                return;
            }
            let rl = CFRunLoopGetCurrent();
            CFRunLoopAddSource(rl, src, kCFRunLoopCommonModes);
            CGEventTapEnable(tap, true);
            let _ = ready_tx.send(Ok(()));
            CFRunLoopRun();
            CFRelease(src);
            CFRelease(tap);
        })
        .map_err(|e| format!("Failed to spawn macOS capture thread: {e}"))?;

    ready_rx
        .recv()
        .unwrap_or_else(|_| Err("macOS capture thread exited before init".into()))
}

#[cfg(target_os = "macos")]
pub fn style_mac_popup_windows() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSWindowCollectionBehavior};

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let windows = app.windows();
    for win in windows {
        let title = win.title().to_string();
        let is_popup = title.is_empty() && !win.styleMask().contains(objc2_app_kit::NSWindowStyleMask::Titled);
        if is_popup {
            win.setIgnoresMouseEvents(true);
            win.setLevel(25); // NSStatusWindowLevel
            win.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_os_keyboard_mapping_adapts_shortcuts_and_preserves_physical_keys() {
        // Windows Ctrl+C -> Mac Cmd+C when adapting shortcuts
        assert_eq!(vk_to_macos_keycode(0xA2, false, true), Some(55)); // VK_LCONTROL -> kVK_Command
        assert_eq!(vk_to_macos_keycode(0x43, false, true), Some(8)); // 'C' -> kVK_ANSI_C
        assert_eq!(vk_to_macos_keycode(0x5B, true, true), Some(59)); // VK_LWIN -> kVK_Control

        // Physical mode (e.g. Mac <-> Mac or adaptation off): Ctrl -> Control, Win -> Command
        assert_eq!(vk_to_macos_keycode(0xA2, false, false), Some(59));
        assert_eq!(vk_to_macos_keycode(0x5B, true, false), Some(55));

        // Mac -> Windows: Cmd+C -> Ctrl+C when adapting shortcuts
        assert_eq!(macos_keycode_to_vk(55, true), Some((0xA2, 0x1D, false)));
        assert_eq!(macos_keycode_to_vk(8, true), Some((0x43, 0x2E, false)));
        assert_eq!(macos_keycode_to_vk(59, true), Some((0x5B, 0x5B, true)));

        // Mac -> Windows physical mode: Cmd -> Win, Ctrl -> Ctrl
        assert_eq!(macos_keycode_to_vk(55, false), Some((0x5B, 0x5B, true)));
        assert_eq!(macos_keycode_to_vk(59, false), Some((0xA2, 0x1D, false)));
    }
}
