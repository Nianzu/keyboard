//! Build-time config: reads `lighting.toml` (and `[layout]`, `[keymap]`, `[split]` from
//! `keyboard.toml`) and writes the [`Config`] the firmware is compiled with.
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.
//!
//! Used from the firmware's `build.rs`:
//! ```ignore
//! let config = keybo_lighting::config::build(&keyboard_toml, &lighting_toml)?;
//! std::fs::write(out, keybo_lighting::config::to_rust(config))?;
//! ```
//! A mistake in `lighting.toml` (unknown option, bad colour, key that does not exist)
//! stops the build with a message naming the option.

use std::fmt::Write as _;

use serde::Deserialize;

use crate::{
    AnimationStyle, Category, Config, LayerOverride, Rgb, Settings, CATEGORY_COUNT, MAX_LAYERS, MAX_LEDS, MAX_POSITIONS,
};

/// The battery switch is rated 300 mA, and the boost converter draws ~1.2x the LED current.
pub const MAX_CURRENT_LIMIT_MA: u16 = 180;

// ------------------------------------------------------------------ lighting.toml

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LightingFile {
    enabled: bool,
    brightness_percent: u8,
    battery_saver: bool,
    max_current_ma: u16,
    idle_timeout_s: u32,
    active_link_latency: u16,
    transparent_dim_percent: u8,
    default_color: Color,
    led_chain: Vec<String>,
    #[serde(default)]
    class_color: Vec<ClassColor>,
    #[serde(default)]
    layer_override: Vec<LayerOverrideEntry>,
    keypress: Fade,
    power_on: AnimationEntry,
    charging: AnimationEntry,
    low_battery: LowBatteryEntry,
    battery_gauge: GaugeEntry,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClassColor {
    classes: Vec<Category>,
    color: Color,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LayerOverrideEntry {
    layer: u8,
    keys: Vec<String>,
    color: Color,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fade {
    color: Color,
    fade_ms: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnimationEntry {
    color: Color,
    duration_ms: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LowBatteryEntry {
    color: Color,
    duration_ms: u16,
    below_percent: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GaugeEntry {
    duration_ms: u16,
}

/// "#rrggbb", or a colour name.
#[derive(Clone, Copy, Deserialize)]
#[serde(try_from = "String")]
struct Color(Rgb);

impl TryFrom<String> for Color {
    type Error = String;

    fn try_from(text: String) -> Result<Color, String> {
        parse_color(&text).map(Color)
    }
}

pub fn parse_color(text: &str) -> Result<Rgb, String> {
    let named = match text.to_ascii_lowercase().as_str() {
        "off" | "black" => Some(Rgb::BLACK),
        "white" => Some(Rgb::WHITE),
        "red" => Some(Rgb::RED),
        "orange" => Some(Rgb::new(255, 90, 0)),
        "amber" => Some(Rgb::new(255, 150, 0)),
        "yellow" => Some(Rgb::YELLOW),
        "green" => Some(Rgb::GREEN),
        "cyan" => Some(Rgb::new(0, 220, 255)),
        "blue" => Some(Rgb::new(0, 60, 255)),
        "purple" => Some(Rgb::new(140, 0, 255)),
        "magenta" => Some(Rgb::new(255, 0, 200)),
        _ => None,
    };
    if let Some(color) = named {
        return Ok(color);
    }
    let hex = text.strip_prefix('#').unwrap_or(text);
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let value = u32::from_str_radix(hex, 16).unwrap();
        return Ok(Rgb::new((value >> 16) as u8, (value >> 8) as u8, value as u8));
    }
    Err(format!(
        "`{text}` is not a colour (use \"#rrggbb\" or a name like \"red\")"
    ))
}

// ------------------------------------------------------------------ keyboard.toml (the parts we read)

#[derive(Deserialize)]
struct KeyboardFile {
    layout: LayoutSection,
    keymap: KeymapSection,
    split: Option<SplitSection>,
}

#[derive(Deserialize)]
struct LayoutSection {
    rows: u8,
    cols: u8,
    map: String,
}

#[derive(Deserialize)]
struct KeymapSection {
    layers: Option<u8>,
    #[serde(default)]
    layer: Vec<toml::Value>,
}

#[derive(Deserialize)]
struct SplitSection {
    #[serde(default)]
    peripheral: Vec<PeripheralSection>,
}

#[derive(Deserialize)]
struct PeripheralSection {
    col_offset: u8,
}

/// Key positions from `[layout]`: which exist, where they sit, and which half they are on.
struct Layout {
    rows: u8,
    cols: u8,
    split_col: u8,
    present: u64,
    key_x: [i16; MAX_POSITIONS],
}

impl Layout {
    fn position(&self, row: u8, col: u8) -> usize {
        row as usize * self.cols as usize + col as usize
    }

    fn has(&self, position: usize) -> bool {
        self.present & (1 << position) != 0
    }

    /// Column `local_col` counted from the outer edge of a half -> global column.
    fn global_col(&self, right: bool, local_col: u8) -> Option<u8> {
        let half_cols = if right {
            self.cols - self.split_col
        } else {
            self.split_col
        };
        if local_col >= half_cols {
            return None;
        }
        Some(if right { self.cols - 1 - local_col } else { local_col })
    }

    /// An `led_chain` name on one half: "T0".."Tn" = thumbs (last row) from the outer edge,
    /// "R1C3" = row 1, column 3 from the outer edge.
    fn chain_position(&self, name: &str, right: bool) -> Option<usize> {
        let upper = name.to_ascii_uppercase();
        let (row, local_col) = if let Some(index) = upper.strip_prefix('T') {
            let thumb_row = self.rows - 1;
            let index: usize = index.parse().ok()?;
            let thumbs: Vec<usize> = (0..self.cols)
                .filter_map(|c| self.global_col(right, c))
                .map(|col| self.position(thumb_row, col))
                .filter(|&p| self.has(p))
                .collect();
            return thumbs.get(index).copied();
        } else {
            let (row, col) = upper.strip_prefix('R')?.split_once('C')?;
            (row.parse::<u8>().ok()?, col.parse::<u8>().ok()?)
        };
        if row >= self.rows {
            return None;
        }
        let position = self.position(row, self.global_col(right, local_col)?);
        self.has(position).then_some(position)
    }

    /// "(row,col)" on the whole keyboard -> position.
    fn key_position(&self, text: &str) -> Result<usize, String> {
        let (row, col) = parse_row_col(text).ok_or_else(|| format!("`{text}` should look like \"(row,col)\""))?;
        if row >= self.rows as usize || col >= self.cols as usize || !self.has(row * self.cols as usize + col) {
            return Err(format!("`{text}` is not a key in keyboard.toml [layout]"));
        }
        Ok(row * self.cols as usize + col)
    }
}

fn parse_row_col(text: &str) -> Option<(usize, usize)> {
    let inner = text.trim().strip_prefix('(')?.strip_suffix(')')?;
    let (row, col) = inner.split_once(',')?;
    Some((row.trim().parse().ok()?, col.trim().parse().ok()?))
}

/// `[layout] map`: "(r,c)" keys and "[n]" gaps of n key widths, one line per row.
fn read_layout(keyboard: &KeyboardFile) -> Result<Layout, String> {
    let (rows, cols) = (keyboard.layout.rows, keyboard.layout.cols);
    if rows as usize * cols as usize > MAX_POSITIONS {
        return Err(format!(
            "keyboard.toml [layout]: {rows}x{cols} has more than {MAX_POSITIONS} positions"
        ));
    }
    let split_col = keyboard
        .split
        .as_ref()
        .and_then(|split| split.peripheral.first())
        .map_or(cols, |peripheral| peripheral.col_offset);
    let mut layout = Layout {
        rows,
        cols,
        split_col,
        present: 0,
        key_x: [0; MAX_POSITIONS],
    };
    for line in keyboard.layout.map.lines() {
        let mut x_tenths = 0i16;
        let mut rest = line.trim();
        while !rest.is_empty() {
            let close = rest
                .find([')', ']'])
                .ok_or("keyboard.toml [layout] map: unclosed `(` or `[`")?;
            let token = &rest[..=close];
            rest = rest[close + 1..].trim_start();
            if let Some(gap) = token.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                let gap: f32 = gap
                    .trim()
                    .parse()
                    .map_err(|_| format!("keyboard.toml [layout] map: bad gap `{token}`"))?;
                x_tenths += (gap * 10.0) as i16;
            } else if let Some((row, col)) = parse_row_col(token) {
                if row < rows as usize && col < cols as usize {
                    let position = row * cols as usize + col;
                    layout.present |= 1 << position;
                    layout.key_x[position] = x_tenths + 5;
                }
                x_tenths += 10;
            } else {
                return Err(format!(
                    "keyboard.toml [layout] map: `{token}` is not \"(row,col)\" or \"[gap]\""
                ));
            }
        }
    }
    Ok(layout)
}

// ------------------------------------------------------------------ build

fn check_range(name: &str, value: u32, low: u32, high: u32) -> Result<(), String> {
    if value < low || value > high {
        return Err(format!("{name} = {value}: must be {low}..={high}"));
    }
    Ok(())
}

/// Parse both files into the firmware's [`Config`] (leaked: this runs in `build.rs` and tests).
pub fn build(keyboard_toml: &str, lighting_toml: &str) -> Result<&'static Config, String> {
    let keyboard: KeyboardFile = toml::from_str(keyboard_toml).map_err(|e| format!("keyboard.toml: {e}"))?;
    let lighting: LightingFile = toml::from_str(lighting_toml).map_err(|e| format!("lighting.toml: {e}"))?;
    let layout = read_layout(&keyboard)?;
    let num_layers = keyboard
        .keymap
        .layers
        .unwrap_or(keyboard.keymap.layer.len() as u8)
        .clamp(1, MAX_LAYERS as u8);

    check_range("brightness_percent", lighting.brightness_percent as u32, 0, 100)?;
    check_range(
        "transparent_dim_percent",
        lighting.transparent_dim_percent as u32,
        0,
        100,
    )?;
    check_range(
        "max_current_ma",
        lighting.max_current_ma as u32,
        10,
        MAX_CURRENT_LIMIT_MA as u32,
    )?;
    check_range("active_link_latency", lighting.active_link_latency as u32, 0, 30)?;
    check_range("idle_timeout_s", lighting.idle_timeout_s, 0, 86_400)?;
    check_range("keypress.fade_ms", lighting.keypress.fade_ms as u32, 0, 10_000)?;
    check_range(
        "power_on.duration_ms",
        lighting.power_on.duration_ms as u32,
        100,
        10_000,
    )?;
    check_range(
        "charging.duration_ms",
        lighting.charging.duration_ms as u32,
        100,
        10_000,
    )?;
    check_range(
        "low_battery.duration_ms",
        lighting.low_battery.duration_ms as u32,
        100,
        10_000,
    )?;
    check_range(
        "low_battery.below_percent",
        lighting.low_battery.below_percent as u32,
        1,
        100,
    )?;
    check_range(
        "battery_gauge.duration_ms",
        lighting.battery_gauge.duration_ms as u32,
        1000,
        10_000,
    )?;

    // key colours: default first, then each [[class_color]] in order
    let mut class_colors = [lighting.default_color.0; CATEGORY_COUNT];
    for (i, entry) in lighting.class_color.iter().enumerate() {
        for &class in &entry.classes {
            if matches!(class, Category::None | Category::Transparent) {
                return Err(format!(
                    "class_color[{i}]: `none` and `transparent` keys have no colour of their own"
                ));
            }
            class_colors[class as usize] = entry.color.0;
        }
    }

    let mut layer_overrides = vec![];
    for (i, entry) in lighting.layer_override.iter().enumerate() {
        if entry.layer >= num_layers {
            return Err(format!(
                "layer_override[{i}].layer = {}: the keymap has {num_layers} layers",
                entry.layer
            ));
        }
        let mut keys = 0u64;
        for key in &entry.keys {
            keys |= 1
                << layout
                    .key_position(key)
                    .map_err(|e| format!("layer_override[{i}].keys: {e}"))?;
        }
        layer_overrides.push(LayerOverride {
            layer: entry.layer,
            keys,
            color: entry.color.0,
        });
    }

    if lighting.led_chain.is_empty() || lighting.led_chain.len() > MAX_LEDS {
        return Err(format!("led_chain: 1..={MAX_LEDS} LEDs"));
    }
    let mut led_left = vec![];
    let mut led_right = vec![];
    for name in &lighting.led_chain {
        for (right, chain) in [(false, &mut led_left), (true, &mut led_right)] {
            let position = layout.chain_position(name, right).ok_or_else(|| {
                format!("led_chain: `{name}` is not a key (use \"T0\"..\"T2\" or \"R<row>C<col>\", col 0 = outer edge)")
            })? as u8;
            if chain.contains(&position) {
                return Err(format!("led_chain: `{name}` is listed twice"));
            }
            chain.push(position);
        }
    }

    let right_positions: Vec<u8> = (0..layout.rows as usize * layout.cols as usize)
        .filter(|&p| layout.has(p) && (p % layout.cols as usize) as u8 >= layout.split_col)
        .map(|p| p as u8)
        .collect();
    if right_positions.len() > crate::sync::CATEGORY_BYTES * 2 {
        return Err("the right half has more keys than one categories message carries (26)".into());
    }

    let mut config = Config {
        hash: 0,
        rows: layout.rows,
        cols: layout.cols,
        split_col: layout.split_col,
        num_layers,
        defaults: Settings {
            enabled: lighting.enabled,
            brightness_percent: lighting.brightness_percent,
            battery_saver: lighting.battery_saver,
        },
        class_colors,
        transparent_dim_percent: lighting.transparent_dim_percent,
        layer_overrides: layer_overrides.leak(),
        keypress: AnimationStyle {
            color: lighting.keypress.color.0,
            duration_ms: lighting.keypress.fade_ms,
        },
        power_on: AnimationStyle {
            color: lighting.power_on.color.0,
            duration_ms: lighting.power_on.duration_ms,
        },
        charging: AnimationStyle {
            color: lighting.charging.color.0,
            duration_ms: lighting.charging.duration_ms,
        },
        low_battery: AnimationStyle {
            color: lighting.low_battery.color.0,
            duration_ms: lighting.low_battery.duration_ms,
        },
        low_battery_percent: lighting.low_battery.below_percent,
        battery_gauge_ms: lighting.battery_gauge.duration_ms,
        idle_timeout_ms: lighting.idle_timeout_s * 1000,
        // 30 is RMK's own value, so 30 means "leave the link alone"
        active_link_latency: (lighting.active_link_latency != 30).then_some(lighting.active_link_latency),
        max_current_ma: lighting.max_current_ma,
        key_x: layout.key_x,
        present: layout.present,
        led_left: led_left.leak(),
        led_right: led_right.leak(),
        right_positions: right_positions.leak(),
    };
    config.hash = fnv16(&fields_as_rust(&config));
    Ok(Box::leak(Box::new(config)))
}

fn fnv16(text: &str) -> u16 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    ((hash >> 16) ^ (hash & 0xffff)) as u16
}

// ------------------------------------------------------------------ Rust output

fn rgb(color: Rgb) -> String {
    format!("::keybo_lighting::Rgb::new({}, {}, {})", color.r, color.g, color.b)
}

fn style(style: AnimationStyle) -> String {
    format!(
        "::keybo_lighting::AnimationStyle {{ color: {}, duration_ms: {} }}",
        rgb(style.color),
        style.duration_ms
    )
}

/// Every field except `hash`, as Rust field initialisers.
fn fields_as_rust(config: &Config) -> String {
    let mut out = String::new();
    let settings = config.defaults;
    let class_colors: Vec<String> = config.class_colors.iter().map(|&c| rgb(c)).collect();
    let _ = writeln!(
        out,
        "    rows: {}, cols: {}, split_col: {}, num_layers: {},",
        config.rows, config.cols, config.split_col, config.num_layers
    );
    let _ = writeln!(
        out,
        "    defaults: ::keybo_lighting::Settings {{ enabled: {}, brightness_percent: {}, battery_saver: {} }},",
        settings.enabled, settings.brightness_percent, settings.battery_saver
    );
    let _ = writeln!(out, "    class_colors: [{}],", class_colors.join(", "));
    let _ = writeln!(out, "    transparent_dim_percent: {},", config.transparent_dim_percent);
    out.push_str("    layer_overrides: &[\n");
    for o in config.layer_overrides {
        let _ = writeln!(
            out,
            "        ::keybo_lighting::LayerOverride {{ layer: {}, keys: {:#x}, color: {} }},",
            o.layer,
            o.keys,
            rgb(o.color)
        );
    }
    out.push_str("    ],\n");
    let _ = writeln!(out, "    keypress: {},", style(config.keypress));
    let _ = writeln!(out, "    power_on: {},", style(config.power_on));
    let _ = writeln!(out, "    charging: {},", style(config.charging));
    let _ = writeln!(out, "    low_battery: {},", style(config.low_battery));
    let _ = writeln!(
        out,
        "    low_battery_percent: {}, battery_gauge_ms: {},",
        config.low_battery_percent, config.battery_gauge_ms
    );
    let _ = writeln!(
        out,
        "    idle_timeout_ms: {}, active_link_latency: {:?}, max_current_ma: {},",
        config.idle_timeout_ms, config.active_link_latency, config.max_current_ma
    );
    let _ = writeln!(out, "    key_x: {:?},", config.key_x);
    let _ = writeln!(out, "    present: {:#x},", config.present);
    let _ = writeln!(out, "    led_left: &{:?},", config.led_left);
    let _ = writeln!(out, "    led_right: &{:?},", config.led_right);
    let _ = writeln!(out, "    right_positions: &{:?},", config.right_positions);
    out
}

/// The generated Rust: `pub static LIGHTING: ::keybo_lighting::Config = ...;`
pub fn to_rust(config: &Config) -> String {
    format!(
        "// Generated by keybo-lighting from lighting.toml and keyboard.toml. Do not edit.\n\
         pub static LIGHTING: ::keybo_lighting::Config = ::keybo_lighting::Config {{\n    hash: {:#06x},\n{}}};\n",
        config.hash,
        fields_as_rust(config)
    )
}
