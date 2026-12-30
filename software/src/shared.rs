//! What our tasks tell each other on one half. None of these ever block the sender.
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.

use core::sync::atomic::AtomicU32;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::watch::Watch;

/// USB power present (charger task -> LED task and power log).
pub static ON_USB: Watch<CriticalSectionRawMutex, bool, 2> = Watch::new();

/// Key presses on this half since power-up (LED task -> power log, which takes differences).
pub static KEY_PRESSES: AtomicU32 = AtomicU32::new(0);

/// Flash slots in RMK's storage (`rmk::storage::write_user_data`).
pub const SETTINGS_SLOT: u8 = 0;
pub const POWER_LOG_SLOT: u8 = 1;
