//! Split-link messages (16 bytes, RMK fork `SplitUserTxEvent`) and the settings record
//! saved in flash (32 bytes, RMK fork `write_user_data`).
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.
//!
//! The left half owns the settings and reads the keymap. It sends the right half:
//! * `Settings` on connect, on every change and on idle changes; it also carries the left
//!   half's clock, so animations line up across the gap,
//! * `Categories` for the right half's keys, one layer per message, on connect, on wake
//!   and whenever the keymap changes (Vial edits included),
//! * `Wake` with the shared-clock start of the power-on sweep,
//! * `BatteryGauge` when the battery gauge key is pressed.
//!
//! The right half sends `Request` when the link comes up.

use crate::{Category, Config, Settings, MAX_POSITIONS};

pub const MESSAGE_LEN: usize = 16;
pub const RECORD_LEN: usize = 32;
/// Packed categories in one message: 4 bits each, 26 positions.
pub const CATEGORY_BYTES: usize = 13;

const TAG_SETTINGS: u8 = 0x10;
const TAG_CATEGORIES: u8 = 0x11;
const TAG_WAKE: u8 = 0x12;
const TAG_BATTERY_GAUGE: u8 = 0x13;
const TAG_REQUEST: u8 = 0x20;

const RECORD_MAGIC: u8 = 0x4B; // 'K'
const RECORD_SETTINGS: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    Settings {
        settings: [u8; Settings::BYTES],
        idle: bool,
        test_mode: bool,
        /// The left half's clock when it sent this.
        clock_ms: u32,
    },
    Categories {
        layer: u8,
        packed: [u8; CATEGORY_BYTES],
    },
    Wake {
        start_ms: u32,
    },
    BatteryGauge,
    Request,
}

impl Message {
    pub fn encode(&self) -> [u8; MESSAGE_LEN] {
        let mut bytes = [0u8; MESSAGE_LEN];
        match *self {
            Message::Settings {
                settings,
                idle,
                test_mode,
                clock_ms,
            } => {
                bytes[0] = TAG_SETTINGS;
                bytes[1] = idle as u8 | (test_mode as u8) << 1;
                bytes[2..6].copy_from_slice(&clock_ms.to_le_bytes());
                bytes[6..6 + Settings::BYTES].copy_from_slice(&settings);
            }
            Message::Categories { layer, packed } => {
                bytes[0] = TAG_CATEGORIES;
                bytes[1] = layer;
                bytes[2..2 + CATEGORY_BYTES].copy_from_slice(&packed);
            }
            Message::Wake { start_ms } => {
                bytes[0] = TAG_WAKE;
                bytes[1..5].copy_from_slice(&start_ms.to_le_bytes());
            }
            Message::BatteryGauge => bytes[0] = TAG_BATTERY_GAUGE,
            Message::Request => bytes[0] = TAG_REQUEST,
        }
        bytes
    }

    pub fn decode(bytes: &[u8; MESSAGE_LEN]) -> Option<Message> {
        let u32_at = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        match bytes[0] {
            TAG_SETTINGS => Some(Message::Settings {
                idle: bytes[1] & 1 != 0,
                test_mode: bytes[1] & 2 != 0,
                clock_ms: u32_at(2),
                settings: [bytes[6], bytes[7]],
            }),
            TAG_CATEGORIES => {
                let mut packed = [0u8; CATEGORY_BYTES];
                packed.copy_from_slice(&bytes[2..2 + CATEGORY_BYTES]);
                Some(Message::Categories {
                    layer: bytes[1],
                    packed,
                })
            }
            TAG_WAKE => Some(Message::Wake { start_ms: u32_at(1) }),
            TAG_BATTERY_GAUGE => Some(Message::BatteryGauge),
            TAG_REQUEST => Some(Message::Request),
            _ => None,
        }
    }
}

/// Pack the right half's categories of one layer, 4 bits each.
pub fn pack_categories(config: &Config, layer: &[u8; MAX_POSITIONS]) -> [u8; CATEGORY_BYTES] {
    let mut packed = [0u8; CATEGORY_BYTES];
    for (i, &position) in config.right_positions.iter().enumerate().take(CATEGORY_BYTES * 2) {
        let category = layer[position as usize] & 0x0F;
        packed[i / 2] |= if i % 2 == 0 { category } else { category << 4 };
    }
    packed
}

/// Unpack into a full layer (positions not on the right half are left as they are).
pub fn unpack_categories(config: &Config, packed: &[u8; CATEGORY_BYTES], layer: &mut [u8; MAX_POSITIONS]) {
    for (i, &position) in config.right_positions.iter().enumerate().take(CATEGORY_BYTES * 2) {
        let category = if i % 2 == 0 {
            packed[i / 2] & 0x0F
        } else {
            packed[i / 2] >> 4
        };
        layer[position as usize] = Category::from_u8(category) as u8;
    }
}

pub fn settings_record(config: &Config, settings: &Settings) -> [u8; RECORD_LEN] {
    let mut record = [0u8; RECORD_LEN];
    record[0] = RECORD_MAGIC;
    record[1] = RECORD_SETTINGS;
    record[2..4].copy_from_slice(&config.hash.to_le_bytes());
    record[4..4 + Settings::BYTES].copy_from_slice(&settings.to_bytes());
    record
}

/// Saved settings, or `None` when absent or saved by a build with another `lighting.toml`
/// (then the file's values apply).
pub fn parse_settings_record(config: &Config, record: &[u8; RECORD_LEN]) -> Option<Settings> {
    let saved_hash = u16::from_le_bytes([record[2], record[3]]);
    if record[0] != RECORD_MAGIC || record[1] != RECORD_SETTINGS || saved_hash != config.hash {
        return None;
    }
    Some(Settings::from_bytes([record[4], record[5]]))
}
