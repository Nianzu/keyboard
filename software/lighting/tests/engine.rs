//! Engine and config tests against fixed copies of keyboard.toml and lighting.toml
//! (tests/fixtures/), so editing the real files never breaks them.
//! Written with Claude (AI-assisted), per the keybo AI policy.
//!
//! cargo test -p keybo-lighting --features rmk,build --target x86_64-unknown-linux-gnu

use keybo_lighting::engine::Animation;
use keybo_lighting::sync::{self, Message};
use keybo_lighting::{config, Category, Config, Engine, Frame, Rgb, Settings, Side, MAX_POSITIONS};

const KEYBOARD_TOML: &str = include_str!("fixtures/keyboard.toml");
const LIGHTING_TOML: &str = include_str!("fixtures/lighting.toml");

fn config() -> &'static Config {
    config::build(KEYBOARD_TOML, LIGHTING_TOML).expect("fixtures should parse")
}

/// Layer 0: letters everywhere but `No` on the outer bottom corners, layer keys on the inner
/// thumbs. Layer 1: navigation, with `_` on the left outer thumb.
fn engine(side: Side) -> Engine {
    let config = config();
    let mut engine = Engine::new(config, side);
    let mut layer0 = [Category::None as u8; MAX_POSITIONS];
    let mut layer1 = [Category::None as u8; MAX_POSITIONS];
    for position in 0..MAX_POSITIONS {
        if config.present & (1 << position) != 0 {
            layer0[position] = Category::Letter as u8;
            layer1[position] = Category::Navigation as u8;
        }
    }
    layer0[config.position(2, 0)] = Category::None as u8;
    layer0[config.position(2, 11)] = Category::None as u8;
    layer0[config.position(3, 5)] = Category::Layer as u8;
    layer0[config.position(3, 6)] = Category::Layer as u8;
    layer1[config.position(3, 3)] = Category::Transparent as u8;
    engine.set_layer_categories(0, &layer0);
    engine.set_layer_categories(1, &layer1);
    let mut settings = engine.settings();
    settings.brightness_percent = 100;
    engine.set_settings(settings);
    engine.set_on_usb(false, 0);
    engine
}

fn render(engine: &mut Engine, now_ms: u32) -> ([Rgb; 21], Frame) {
    let mut out = [Rgb::BLACK; 21];
    let frame = engine.render(now_ms, &mut out);
    (out, frame)
}

fn led_of(engine: &Engine, row: u8, col: u8) -> usize {
    let position = engine.config().position(row, col) as u8;
    engine
        .config()
        .leds(engine.side())
        .iter()
        .position(|&p| p == position)
        .expect("position has an LED")
}

fn brightness(color: Rgb) -> u32 {
    color.channel_sum()
}

#[test]
fn config_from_fixtures() {
    let c = config();
    assert_eq!((c.rows, c.cols, c.split_col, c.num_layers), (4, 12, 6, 4));
    assert_eq!(
        (c.led_left.len(), c.led_right.len(), c.right_positions.len()),
        (21, 21, 21)
    );
    // D1 = inner thumb (T2) on both halves, D19 = R0C0 = outer top corner
    assert_eq!(c.led_left[0] as usize, c.position(3, 5));
    assert_eq!(c.led_right[0] as usize, c.position(3, 6));
    assert_eq!(c.led_left[18] as usize, c.position(0, 0));
    assert_eq!(c.led_right[18] as usize, c.position(0, 11));
    assert_eq!(
        c.class_colors[Category::User as usize],
        config::parse_color("amber").unwrap()
    );
    assert_eq!(
        c.class_colors[Category::Media as usize],
        config::parse_color("#46465a").unwrap()
    );
    assert_eq!(c.layer_overrides.len(), 1);
    assert_eq!(c.layer_overrides[0].keys.count_ones(), 4);
    // the layout gap puts the right half one key further right; thumbs line up with column 3
    assert_eq!(c.key_x[c.position(0, 6)] - c.key_x[c.position(0, 5)], 20);
    assert_eq!(c.key_x[c.position(3, 3)], c.key_x[c.position(0, 3)]);
    assert_eq!(c.active_link_latency, Some(10));
    let rust = config::to_rust(c);
    assert!(rust.contains("pub static LIGHTING: ::keybo_lighting::Config"));
    assert!(!rust.contains("\nuse "), "the generated file must not import anything");
}

#[test]
fn key_colours_follow_categories_and_layers() {
    let mut e = engine(Side::Left);
    let letter = e.config().class_colors[Category::Letter as usize];
    let (out, frame) = render(&mut e, 0);
    assert_eq!(frame.next_frame_ms, None, "a static frame asks for no redraws");
    assert!(brightness(out[led_of(&e, 0, 1)]) > 0);
    assert_eq!(out[led_of(&e, 2, 0)], Rgb::BLACK, "`No` keys are dark");
    // same hue as the class colour (blue-dominant letter colour)
    let lit = out[led_of(&e, 0, 1)];
    assert!(lit.b > lit.r && lit.b > lit.g && letter.b > letter.r);

    e.set_layer(1);
    let (out1, _) = render(&mut e, 10);
    let transparent = out1[led_of(&e, 3, 3)];
    let navigation = out1[led_of(&e, 3, 4)];
    assert!(
        brightness(transparent) > 0 && brightness(transparent) < brightness(out[led_of(&e, 3, 3)]),
        "`_` shows the layer below, dimmed"
    );
    assert!(brightness(navigation) > 0);
}

#[test]
fn layer_override_only_on_its_layer() {
    let mut e = engine(Side::Right);
    let (base, _) = render(&mut e, 0);
    e.set_layer(1);
    let (layer1, _) = render(&mut e, 10);
    let arrow = led_of(&e, 1, 8);
    assert_eq!(layer1[arrow].r, layer1[arrow].g, "override is white");
    assert_eq!(layer1[arrow].g, layer1[arrow].b);
    assert_ne!(base[arrow].r, base[arrow].b, "layer 0 keeps the class colour");
}

#[test]
fn battery_saver_dark_until_another_layer() {
    let mut e = engine(Side::Left);
    let mut settings = e.settings();
    settings.battery_saver = true;
    e.set_settings(settings);
    let (out, frame) = render(&mut e, 0);
    assert!(out.iter().all(|c| c.is_black()));
    assert!(!frame.lit, "all black: the firmware switches the LED rail off");
    e.set_layer(1);
    let (out, _) = render(&mut e, 10);
    assert!(out.iter().any(|c| !c.is_black()));
}

#[test]
fn key_press_glows_then_fades() {
    let mut e = engine(Side::Left);
    let position = e.config().position(1, 2);
    let led = led_of(&e, 1, 2);
    let (before, _) = render(&mut e, 0);
    e.key(position, true, 100);
    let (held, frame) = render(&mut e, 120);
    assert_ne!(held[led], before[led]);
    assert_eq!(frame.next_frame_ms, None, "a held key is a static frame");
    e.key(position, false, 1000);
    let (fading, frame) = render(&mut e, 1250);
    assert!(frame.next_frame_ms.is_some(), "the fade animates");
    assert_ne!(fading[led], held[led]);
    let (done, frame) = render(&mut e, 1600);
    assert_eq!(done[led], before[led]);
    assert_eq!(frame.next_frame_ms, None);
}

#[test]
fn power_on_sweeps_left_to_right_across_both_halves() {
    let mut left = engine(Side::Left);
    let mut right = engine(Side::Right);
    left.wake(0);
    right.wake(0);
    let duration = left.config().power_on.duration_ms as u32;
    // early (the band starts just off the left edge): left outer keys lit, the inner left
    // keys and all right keys still dark
    let (l, _) = render(&mut left, duration * 3 / 10);
    let (r, _) = render(&mut right, duration * 3 / 10);
    assert!(brightness(l[led_of(&left, 0, 0)]) > 0);
    assert!(l[led_of(&left, 0, 5)].is_black());
    assert!(r.iter().all(|c| c.is_black()));
    // late: the left half is fully shown, the band is on the right half's outer keys
    let (l, _) = render(&mut left, duration * 9 / 10);
    let (r, _) = render(&mut right, duration * 9 / 10);
    assert!(brightness(l[led_of(&left, 0, 5)]) > 0);
    assert!(brightness(r[led_of(&right, 0, 6)]) > 0);
    // done
    render(&mut left, duration + 10);
    assert_eq!(left.animation(), None);
}

#[test]
fn second_wake_moves_the_sweep_start() {
    let mut right = engine(Side::Right);
    right.wake(0); // woke itself on its own key press
    right.wake(40); // the left half's wake message, with its start time
    let duration = right.config().power_on.duration_ms as u32;
    render(&mut right, duration + 20);
    assert_eq!(
        right.animation(),
        Some(Animation::PowerOn),
        "still running from the later start"
    );
}

#[test]
fn charging_waves_from_the_inner_edge_on_plug_in_only() {
    let config = config();
    let mut e = Engine::new(config, Side::Right);
    e.set_on_usb(true, 0);
    assert_eq!(e.animation(), None, "the first reading after power-up is not a plug-in");
    e.set_on_usb(false, 10);
    e.set_on_usb(true, 1000);
    assert_eq!(e.animation(), Some(Animation::Charging));
    let duration = config.charging.duration_ms as u32;
    let (out, _) = render(&mut e, 1000 + duration * 45 / 100);
    assert!(brightness(out[led_of(&e, 0, 6)]) > 0, "inner column first");
    assert!(out[led_of(&e, 0, 11)].is_black(), "outer column not reached yet");

    // the left half runs the same wave mirrored
    let mut left = Engine::new(config, Side::Left);
    left.set_on_usb(false, 0);
    left.set_on_usb(true, 1000);
    let (out, _) = render(&mut left, 1000 + duration * 45 / 100);
    assert!(brightness(out[led_of(&left, 0, 5)]) > 0);
    assert!(out[led_of(&left, 0, 0)].is_black());
}

#[test]
fn battery_animations_show_with_leds_off_or_idle() {
    let mut e = engine(Side::Left);
    let mut settings = e.settings();
    settings.enabled = false;
    e.set_settings(settings);
    e.set_idle(true);
    e.set_on_usb(true, 100);
    let halfway = 100 + e.config().charging.duration_ms as u32 / 2;
    let (out, frame) = render(&mut e, halfway);
    assert!(frame.lit);
    assert!(out.iter().any(|c| c.g > c.r));
}

#[test]
fn low_battery_plays_once_per_drop_and_on_each_wake() {
    let mut e = engine(Side::Left);
    e.set_battery_percent(50, 0);
    assert_eq!(e.animation(), None);
    e.set_battery_percent(14, 100);
    assert_eq!(e.animation(), Some(Animation::LowBattery));
    render(&mut e, 10_000);
    assert_eq!(e.animation(), None);
    e.set_battery_percent(13, 10_100);
    e.set_battery_percent(15, 10_200); // a noisy reading just above the threshold
    e.set_battery_percent(14, 10_300);
    assert_eq!(
        e.animation(),
        None,
        "debounced: no second warning without a real recovery"
    );
    e.wake(10_400);
    assert_eq!(
        e.animation(),
        Some(Animation::LowBattery),
        "waking while low warns again"
    );
    render(&mut e, 20_000);
    e.set_battery_percent(18, 20_100); // 3 % above the threshold re-arms
    e.set_battery_percent(14, 20_200);
    assert_eq!(e.animation(), Some(Animation::LowBattery));
    render(&mut e, 30_000);
    e.set_on_usb(true, 30_100); // charging: no low-battery warnings, readings ignored
    render(&mut e, 40_000);
    e.set_battery_percent(5, 40_100);
    e.wake(40_200);
    assert_eq!(e.animation(), Some(Animation::PowerOn));
}

#[test]
fn battery_reading_before_the_charger_counts() {
    let mut e = Engine::new(config(), Side::Left);
    e.set_battery_percent(10, 0); // RMK's first reading can come before ours
    assert_eq!(e.animation(), None);
    e.set_on_usb(false, 5);
    assert_eq!(e.animation(), Some(Animation::LowBattery));
}

#[test]
fn unplugging_uses_the_latest_battery_reading() {
    let mut e = engine(Side::Left);
    e.set_battery_percent(60, 0);
    e.set_on_usb(true, 10);
    e.set_battery_percent(100, 20); // charged; RMK will not report 100 % again after unplugging
    e.set_on_usb(false, 30);
    render(&mut e, 10_000);
    e.show_battery_gauge(10_000);
    let (out, _) = render(&mut e, 11_000);
    assert_eq!(out.iter().filter(|c| !c.is_black()).count(), 21);
}

fn lit_after_fill(percent: u8) -> (usize, Rgb, Engine, [Rgb; 21]) {
    let mut e = engine(Side::Right);
    e.set_battery_percent(percent, 0);
    render(&mut e, 5000); // let any low-battery wave finish
    e.show_battery_gauge(10_000);
    let (out, _) = render(&mut e, 10_000 + 1000);
    let lit: Vec<&Rgb> = out.iter().filter(|c| !c.is_black()).collect();
    (lit.len(), *lit.first().copied().unwrap_or(&Rgb::BLACK), e, out)
}

#[test]
fn battery_gauge_lights_its_percent_of_keys() {
    let (count, color, e, out) = lit_after_fill(50);
    assert_eq!(count, 11, "50 % of 21 keys");
    assert!(color.g > color.r, "green from 50 %");
    assert!(brightness(out[led_of(&e, 0, 6)]) > 0, "fills from the inner edge");
    assert!(out[led_of(&e, 0, 11)].is_black());
    let (count, color, _, _) = lit_after_fill(30);
    assert_eq!(count, 6);
    assert!(color.r > 0 && color.g > 0 && color.b == 0, "yellow below 50 %");
    let (count, color, _, _) = lit_after_fill(10);
    assert_eq!(count, 2);
    assert!(color.r > 0 && color.g == 0, "red below 20 %");
}

#[test]
fn idle_and_sleep_go_dark() {
    let mut e = engine(Side::Left);
    e.set_idle(true);
    let (_, frame) = render(&mut e, 0);
    assert!(!frame.lit);
    e.set_idle(false);
    e.set_asleep(true);
    let (_, frame) = render(&mut e, 10);
    assert!(!frame.lit);
}

#[test]
fn current_is_capped() {
    let mut e = engine(Side::Left);
    let mut all_white = [Category::None as u8; MAX_POSITIONS];
    let config = e.config();
    for (position, category) in all_white.iter_mut().enumerate() {
        if config.present & (1 << position) != 0 {
            *category = Category::Letter as u8;
        }
    }
    e.set_layer_categories(0, &all_white);
    e.key(config.position(0, 0), true, 0); // glow is near white
    let (_, frame) = render(&mut e, 0);
    assert!(frame.current_ma <= config.max_current_ma);
    assert!(frame.current_ma > config.max_current_ma / 2);
}

#[test]
fn sync_round_trips() {
    let c = config();
    let messages = [
        Message::Settings {
            settings: c.defaults.to_bytes(),
            idle: true,
            test_mode: false,
            clock_ms: 123_456,
        },
        Message::Categories {
            layer: 2,
            packed: [0x21; sync::CATEGORY_BYTES],
        },
        Message::Wake { start_ms: 0xDEAD_BEEF },
        Message::BatteryGauge,
        Message::Request,
    ];
    for message in messages {
        assert_eq!(Message::decode(&message.encode()), Some(message));
    }
    assert_eq!(Message::decode(&[0xFF; sync::MESSAGE_LEN]), None);

    let mut layer = [0u8; MAX_POSITIONS];
    for (i, &position) in c.right_positions.iter().enumerate() {
        layer[position as usize] = (i % 16) as u8;
    }
    let mut back = [0u8; MAX_POSITIONS];
    sync::unpack_categories(c, &sync::pack_categories(c, &layer), &mut back);
    assert_eq!(back, layer);

    let settings = Settings {
        enabled: false,
        brightness_percent: 70,
        battery_saver: true,
    };
    let record = sync::settings_record(c, &settings);
    assert_eq!(sync::parse_settings_record(c, &record), Some(settings));
    let mut other_build = record;
    other_build[2] ^= 1; // another lighting.toml
    assert_eq!(sync::parse_settings_record(c, &other_build), None);
}

#[test]
fn config_errors_are_readable() {
    let broken = |from: &str, to: &str| {
        assert!(LIGHTING_TOML.contains(from), "fixture lacks {from}");
        config::build(KEYBOARD_TOML, &LIGHTING_TOML.replacen(from, to, 1)).unwrap_err()
    };
    let e = broken("brightness_percent = 40", "brightness_percent = 140");
    assert!(e.contains("brightness_percent = 140"), "{e}");
    let e = broken("enabled = true", "enabled = true\nsparkle = 1");
    assert!(e.contains("sparkle"), "{e}");
    let e = broken("color = \"#0046ff\"", "color = \"bluish\"");
    assert!(e.contains("bluish"), "{e}");
    let e = broken("\"(1,7)\"", "\"(1,99)\"");
    assert!(e.contains("(1,99)"), "{e}");
    let e = broken("layer = 1", "layer = 9");
    assert!(e.contains("4 layers"), "{e}");
    let e = broken("classes = [\"letter\"]", "classes = [\"transparent\"]");
    assert!(e.contains("transparent"), "{e}");
    let e = broken("classes = [\"letter\"]", "classes = [\"letters\"]");
    assert!(e.contains("letters"), "{e}");
    let e = broken("\"R0C0\"", "\"R9C9\"");
    assert!(e.contains("R9C9"), "{e}");
}
