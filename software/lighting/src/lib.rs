//! keybo-lighting: the per-key RGB engine for keybo.
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.
//!
//! What the LEDs show, drawn in this order:
//!
//! 1. **Key colours**: every key gets the colour of its class (letter, number, modifier,
//!    user key, ...), read live from the keymap, so a Vial edit recolours the key. The
//!    active layer is shown; `No` keys are dark, `_` keys show the layer below, dimmed.
//! 2. **Layer overrides**: fixed colours for chosen keys on a chosen layer.
//! 3. **Key-press glow**: a pressed key shows the glow colour and fades after release.
//! 4. **Animations**: the power-on sweep, the charging and low-battery waves, and the
//!    battery gauge.
//!
//! Then brightness, gamma and a per-half current cap. Everything here is pure logic: the
//! firmware feeds in events and the time, and gets back one colour per LED.
//!
//! The fixed settings come from `lighting.toml` through [`config`] (in `build.rs`); the
//! runtime [`Settings`] change from the lighting keys and are saved in flash.

#![cfg_attr(not(feature = "std"), no_std)]

pub mod color;
pub mod engine;
pub mod sync;

#[cfg(feature = "rmk")]
pub mod categorize;

#[cfg(feature = "build")]
pub mod config;

pub use color::Rgb;
pub use engine::{Engine, Frame, Side};

/// Most key positions the engine tracks (rows x cols of the whole keyboard).
pub const MAX_POSITIONS: usize = 64;
/// Most layers the engine tracks.
pub const MAX_LAYERS: usize = 8;
/// Most LEDs on one half.
pub const MAX_LEDS: usize = 32;

/// What a key does, which decides its colour. Fits in 4 bits for the split link.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "build", derive(serde::Deserialize), serde(rename_all = "snake_case"))]
pub enum Category {
    /// `No`: does nothing, stays dark.
    None = 0,
    /// `_`: falls through to the layer below.
    Transparent = 1,
    Letter = 2,
    Number = 3,
    Symbol = 4,
    Modifier = 5,
    Navigation = 6,
    /// Escape, Tab, Enter, Backspace, Delete, Insert.
    Editing = 7,
    Space = 8,
    /// Layer keys (MO, TG, LT hold, ...).
    Layer = 9,
    /// Keyboard controls: bootloader, lighting keys, system keys.
    System = 10,
    /// `User0`-`User31` (Bluetooth profiles, the battery gauge, ...).
    User = 11,
    /// F1-F24, macros.
    Function = 12,
    Media = 13,
    Mouse = 14,
    Other = 15,
}

/// Number of categories (size of the colour table).
pub const CATEGORY_COUNT: usize = 16;

impl Category {
    pub const fn from_u8(value: u8) -> Category {
        match value {
            1 => Category::Transparent,
            2 => Category::Letter,
            3 => Category::Number,
            4 => Category::Symbol,
            5 => Category::Modifier,
            6 => Category::Navigation,
            7 => Category::Editing,
            8 => Category::Space,
            9 => Category::Layer,
            10 => Category::System,
            11 => Category::User,
            12 => Category::Function,
            13 => Category::Media,
            14 => Category::Mouse,
            15 => Category::Other,
            _ => Category::None,
        }
    }
}

/// Settings that change at runtime (lighting keys), are saved in flash and are synced to
/// the right half. Their starting values come from `lighting.toml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Master switch (`RgbTog`). Battery animations show even when off.
    pub enabled: bool,
    /// 0-100 %, applied before gamma so 50 % looks about half as bright.
    pub brightness_percent: u8,
    /// Battery saver (`BacklightToggle`): the base layer is dark; keys light only while
    /// another layer is active.
    pub battery_saver: bool,
}

impl Settings {
    pub const BYTES: usize = 2;

    pub fn to_bytes(&self) -> [u8; Self::BYTES] {
        let flags = self.enabled as u8 | (self.battery_saver as u8) << 1;
        [flags, self.brightness_percent]
    }

    pub fn from_bytes(bytes: [u8; Self::BYTES]) -> Settings {
        Settings {
            enabled: bytes[0] & 1 != 0,
            battery_saver: bytes[0] & 2 != 0,
            brightness_percent: bytes[1].min(100),
        }
    }
}

/// Fixed colours for chosen keys on one layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerOverride {
    pub layer: u8,
    /// Bit per key position (row * cols + col).
    pub keys: u64,
    pub color: Rgb,
}

/// Colour and length of one animation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimationStyle {
    pub color: Rgb,
    pub duration_ms: u16,
}

/// Everything fixed at build time, generated from `lighting.toml` and `keyboard.toml` by
/// [`config`].
#[derive(Debug)]
pub struct Config {
    /// Changes whenever the generated config changes. Saved settings with another hash are
    /// discarded, so edits to `lighting.toml` take effect after flashing.
    pub hash: u16,
    pub rows: u8,
    pub cols: u8,
    /// First column of the right half.
    pub split_col: u8,
    pub num_layers: u8,
    pub defaults: Settings,
    /// Colour of each key class, indexed by [`Category`].
    pub class_colors: [Rgb; CATEGORY_COUNT],
    /// Brightness of `_` keys showing the layer below, % of normal.
    pub transparent_dim_percent: u8,
    pub layer_overrides: &'static [LayerOverride],
    /// Key-press glow: colour, and fade time after release.
    pub keypress: AnimationStyle,
    /// Left-to-right sweep across both halves on power-up and on waking.
    pub power_on: AnimationStyle,
    /// Wave from the inner edge outwards, on the half that was plugged in.
    pub charging: AnimationStyle,
    /// Wave from the inner edge outwards, on the half whose battery is low.
    pub low_battery: AnimationStyle,
    /// Battery % below which `low_battery` plays.
    pub low_battery_percent: u8,
    pub battery_gauge_ms: u16,
    /// LEDs off after this long without a key press (0 = never).
    pub idle_timeout_ms: u32,
    /// Split-link peripheral latency while keys are in use (`None` = RMK default, 30).
    pub active_link_latency: Option<u16>,
    /// Cap on LED data current per half, mA.
    pub max_current_ma: u16,
    /// Key centre x in tenths of a key width, from `[layout] map`. Index = position.
    pub key_x: [i16; MAX_POSITIONS],
    /// Positions that are real keys.
    pub present: u64,
    /// LED chain order: global key position of LED 0, 1, 2 ... on each half.
    pub led_left: &'static [u8],
    pub led_right: &'static [u8],
    /// Right-half positions in the order the left half sends their categories.
    pub right_positions: &'static [u8],
}

impl Config {
    pub const fn position(&self, row: u8, col: u8) -> usize {
        row as usize * self.cols as usize + col as usize
    }

    pub fn is_right(&self, position: usize) -> bool {
        (position % self.cols as usize) as u8 >= self.split_col
    }

    pub fn leds(&self, side: Side) -> &'static [u8] {
        match side {
            Side::Left => self.led_left,
            Side::Right => self.led_right,
        }
    }
}
