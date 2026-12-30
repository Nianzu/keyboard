//! The lighting engine: state in, one colour per LED out.
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.
//!
//! The firmware calls the setters as things happen (keys, layer, charger, battery, ...)
//! and [`Engine::render`] whenever [`Engine::dirty`] is set or the frame time it asked for
//! has passed. Times are milliseconds from a wrapping `u32` clock.
//!
//! Animations run on the *shared clock*: the left half's clock, which the right half
//! follows through [`Engine::set_clock_offset`], so the power-on sweep crosses the gap
//! between the halves in one piece.

use crate::{AnimationStyle, Category, Config, Rgb, Settings, MAX_LAYERS, MAX_POSITIONS};

/// Frame interval while something is animating.
pub const FRAME_MS: u32 = 33;
/// Width of the sweep's bright band, tenths of a key.
const SWEEP_BAND: i32 = 30;
/// The battery gauge fills over this long, and fades out over the last `GAUGE_FADE_MS`.
const GAUGE_FILL_MS: u32 = 500;
const GAUGE_FADE_MS: u32 = 300;
/// Gauge colour: green from 50 %, yellow from 20 %, red below.
const GAUGE_GREEN_FROM_PERCENT: u8 = 50;
const GAUGE_YELLOW_FROM_PERCENT: u8 = 20;
/// The low-battery wave plays again only after the battery was this far above the threshold.
const LOW_BATTERY_REARM_PERCENT: u8 = 3;
/// SK6812MINI-E: mA per colour channel at full drive.
const LED_CHANNEL_MA: u32 = 12;
/// Brightness of the LED test pattern.
const TEST_BRIGHTNESS_PERCENT: u8 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// Result of one render.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// Render again after this many ms (something is animating), or `None` = only when
    /// [`Engine::dirty`] is set.
    pub next_frame_ms: Option<u32>,
    /// Any LED not black. When false the firmware switches the LED rail off.
    pub lit: bool,
    /// Estimated LED data current after the cap, mA.
    pub current_ma: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Animation {
    /// Left to right across both halves.
    PowerOn,
    /// From the inner edge outwards, on this half.
    Charging,
    /// From the inner edge outwards, on this half.
    LowBattery,
    /// This half's battery %, filling from the inner edge outwards.
    BatteryGauge,
}

#[derive(Clone, Copy, Debug)]
struct RunningAnimation {
    kind: Animation,
    /// Shared-clock time it started.
    start_ms: u32,
}

pub struct Engine {
    config: &'static Config,
    side: Side,
    settings: Settings,
    layer: u8,
    categories: [[u8; MAX_POSITIONS]; MAX_LAYERS],
    held_keys: u64,
    /// Released keys whose glow is still fading.
    fading_keys: u64,
    released_at_ms: [u32; MAX_POSITIONS],
    idle: bool,
    asleep: bool,
    test_mode: bool,
    /// `None` until the first charger reading.
    on_usb: Option<bool>,
    /// This half's battery, last read on battery power.
    battery_percent: Option<u8>,
    /// RMK's latest battery reading, also those taken on USB power.
    latest_battery_reading: Option<u8>,
    /// The low-battery wave already played for this drop below the threshold.
    low_battery_warned: bool,
    animation: Option<RunningAnimation>,
    /// Added to the local clock to get the shared clock (0 on the left half).
    clock_offset_ms: u32,
    /// Sweep geometry, key centres in tenths of a key.
    keyboard_left_x: i16,
    keyboard_right_x: i16,
    /// Inner and outer edge of this half.
    inner_x: i16,
    outer_x: i16,
    dirty: bool,
}

impl Engine {
    pub fn new(config: &'static Config, side: Side) -> Engine {
        let mut engine = Engine {
            config,
            side,
            settings: config.defaults,
            layer: 0,
            categories: [[Category::None as u8; MAX_POSITIONS]; MAX_LAYERS],
            held_keys: 0,
            fading_keys: 0,
            released_at_ms: [0; MAX_POSITIONS],
            idle: false,
            asleep: false,
            test_mode: false,
            on_usb: None,
            battery_percent: None,
            latest_battery_reading: None,
            low_battery_warned: false,
            animation: None,
            clock_offset_ms: 0,
            keyboard_left_x: 0,
            keyboard_right_x: 0,
            inner_x: 0,
            outer_x: 0,
            dirty: true,
        };
        engine.measure_geometry();
        engine
    }

    /// Find the keyboard's left and right edge and this half's inner and outer edge.
    fn measure_geometry(&mut self) {
        let config = self.config;
        let mut keyboard = (i16::MAX, i16::MIN);
        let mut this_half = (i16::MAX, i16::MIN);
        for position in 0..MAX_POSITIONS {
            if config.present & (1 << position) == 0 {
                continue;
            }
            let x = config.key_x[position];
            keyboard = (keyboard.0.min(x), keyboard.1.max(x));
            if config.is_right(position) == (self.side == Side::Right) {
                this_half = (this_half.0.min(x), this_half.1.max(x));
            }
        }
        if keyboard.0 > keyboard.1 {
            return; // no keys at all
        }
        self.keyboard_left_x = keyboard.0;
        self.keyboard_right_x = keyboard.1;
        (self.inner_x, self.outer_x) = match self.side {
            Side::Left => (this_half.1, this_half.0),
            Side::Right => (this_half.0, this_half.1),
        };
    }

    // ------------------------------------------------------------------ state in

    pub fn config(&self) -> &'static Config {
        self.config
    }
    pub fn side(&self) -> Side {
        self.side
    }
    /// Something changed since the last render.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn settings(&self) -> Settings {
        self.settings
    }
    pub fn set_settings(&mut self, settings: Settings) {
        if settings != self.settings {
            self.settings = settings;
            self.dirty = true;
        }
    }

    pub fn layer(&self) -> u8 {
        self.layer
    }
    pub fn set_layer(&mut self, layer: u8) {
        if layer != self.layer {
            self.layer = layer;
            self.dirty = true;
        }
    }

    pub fn categories(&self, layer: u8) -> &[u8; MAX_POSITIONS] {
        &self.categories[(layer as usize).min(MAX_LAYERS - 1)]
    }

    /// Replace a whole layer's categories (global positions). Returns true if it changed.
    pub fn set_layer_categories(&mut self, layer: u8, categories: &[u8; MAX_POSITIONS]) -> bool {
        let Some(slot) = self.categories.get_mut(layer as usize) else {
            return false;
        };
        if slot == categories {
            return false;
        }
        *slot = *categories;
        self.dirty = true;
        true
    }

    /// A key on either half went down or up (global position).
    pub fn key(&mut self, position: usize, pressed: bool, now_ms: u32) {
        if position >= MAX_POSITIONS {
            return;
        }
        let bit = 1u64 << position;
        if pressed {
            self.held_keys |= bit;
            self.fading_keys &= !bit;
        } else if self.held_keys & bit != 0 {
            self.held_keys &= !bit;
            self.fading_keys |= bit;
            self.released_at_ms[position] = now_ms;
        }
        self.dirty = true;
    }

    pub fn is_idle(&self) -> bool {
        self.idle
    }
    pub fn set_idle(&mut self, idle: bool) {
        if idle != self.idle {
            self.idle = idle;
            self.dirty = true;
        }
    }

    pub fn is_asleep(&self) -> bool {
        self.asleep
    }
    pub fn set_asleep(&mut self, asleep: bool) {
        if asleep != self.asleep {
            self.asleep = asleep;
            self.dirty = true;
        }
    }

    pub fn test_mode(&self) -> bool {
        self.test_mode
    }
    /// LED test: LEDs light one by one in chain order (red), and a pressed key lights the
    /// LED the firmware thinks sits under it (white). Shows a wrong `led_chain` at once.
    pub fn set_test_mode(&mut self, on: bool) {
        if on != self.test_mode {
            self.test_mode = on;
            self.dirty = true;
        }
    }

    /// Offset from the local clock to the shared clock (set on the right half from the
    /// left half's messages).
    pub fn set_clock_offset(&mut self, offset_ms: u32) {
        self.clock_offset_ms = offset_ms;
    }
    pub fn shared_time(&self, now_ms: u32) -> u32 {
        now_ms.wrapping_add(self.clock_offset_ms)
    }

    /// This half has USB power. Plugging in plays the charging wave (not the first reading
    /// after power-up) and re-arms the low-battery warning.
    pub fn set_on_usb(&mut self, on_usb: bool, now_ms: u32) {
        let previous = self.on_usb.replace(on_usb);
        if previous == Some(on_usb) {
            return;
        }
        self.dirty = true;
        if on_usb {
            self.low_battery_warned = false;
            if previous == Some(false) {
                self.start(Animation::Charging, self.shared_time(now_ms));
            }
        } else {
            // RMK reports the level only when it changes, so after unplugging start from its
            // latest reading; the next change corrects it if that was the charger's
            if self.latest_battery_reading.is_some() {
                self.battery_percent = self.latest_battery_reading;
            }
            self.check_low_battery(now_ms);
        }
    }

    /// This half's battery %. Ignored on USB power, where the reading is the charger's, so
    /// the gauge then shows the level from before it was plugged in.
    pub fn set_battery_percent(&mut self, percent: u8, now_ms: u32) {
        self.latest_battery_reading = Some(percent);
        if self.on_usb == Some(true) {
            return;
        }
        self.battery_percent = Some(percent);
        self.check_low_battery(now_ms);
    }

    /// Dropping below the threshold plays the low-battery wave once; it plays again only
    /// after charging or after the battery read a few % above the threshold.
    fn check_low_battery(&mut self, now_ms: u32) {
        let (Some(false), Some(percent)) = (self.on_usb, self.battery_percent) else {
            return;
        };
        let threshold = self.config.low_battery_percent;
        if percent < threshold && !self.low_battery_warned {
            self.low_battery_warned = true;
            self.start(Animation::LowBattery, self.shared_time(now_ms));
        } else if percent >= threshold.saturating_add(LOW_BATTERY_REARM_PERCENT) {
            self.low_battery_warned = false;
        }
    }

    pub fn battery_is_low(&self) -> bool {
        self.on_usb == Some(false)
            && self
                .battery_percent
                .is_some_and(|p| p < self.config.low_battery_percent)
    }

    /// Power-up or waking, at `start_ms` on the shared clock: the low-battery wave if the
    /// battery is low, otherwise the power-on sweep. A second call while the sweep plays
    /// (the left half's message after the right half woke itself) only moves its start, so
    /// both halves stay in step.
    pub fn wake(&mut self, start_ms: u32) {
        if self.battery_is_low() {
            self.start(Animation::LowBattery, start_ms);
        } else if let Some(running) = self.animation.as_mut().filter(|a| a.kind == Animation::PowerOn) {
            running.start_ms = start_ms;
        } else if self.settings.enabled {
            self.start(Animation::PowerOn, start_ms);
        }
    }

    /// Battery gauge key: show this half's battery level.
    pub fn show_battery_gauge(&mut self, now_ms: u32) {
        if self.battery_percent.is_some() {
            self.start(Animation::BatteryGauge, self.shared_time(now_ms));
        }
    }

    pub fn animation(&self) -> Option<Animation> {
        self.animation.map(|a| a.kind)
    }

    fn start(&mut self, kind: Animation, start_ms: u32) {
        self.animation = Some(RunningAnimation { kind, start_ms });
        self.dirty = true;
    }

    fn style(&self, kind: Animation) -> AnimationStyle {
        match kind {
            Animation::PowerOn => self.config.power_on,
            Animation::Charging => self.config.charging,
            Animation::LowBattery => self.config.low_battery,
            Animation::BatteryGauge => AnimationStyle {
                color: self.gauge_color(),
                duration_ms: self.config.battery_gauge_ms,
            },
        }
    }

    fn gauge_color(&self) -> Rgb {
        match self.battery_percent.unwrap_or(0) {
            p if p >= GAUGE_GREEN_FROM_PERCENT => Rgb::GREEN,
            p if p >= GAUGE_YELLOW_FROM_PERCENT => Rgb::YELLOW,
            _ => Rgb::RED,
        }
    }

    // ------------------------------------------------------------------ colours out

    /// Category of a key on the active layer, following `_` down the layers, and whether
    /// it came from a lower layer (then it is dimmed).
    fn resolve(&self, position: usize) -> (Category, bool) {
        let top = (self.layer as usize).min(MAX_LAYERS - 1);
        for layer in (0..=top).rev() {
            let category = Category::from_u8(self.categories[layer][position]);
            if category != Category::Transparent {
                return (category, layer != top);
            }
        }
        (Category::None, false)
    }

    fn key_color(&self, position: usize) -> Rgb {
        // the last matching override in lighting.toml wins
        let override_color = self
            .config
            .layer_overrides
            .iter()
            .rev()
            .find(|o| o.layer == self.layer && o.keys & (1 << position) != 0);
        if let Some(o) = override_color {
            return o.color;
        }
        let (category, from_lower_layer) = self.resolve(position);
        let color = match category {
            Category::None | Category::Transparent => Rgb::BLACK,
            _ => self.config.class_colors[category as usize],
        };
        if from_lower_layer {
            color.percent(self.config.transparent_dim_percent)
        } else {
            color
        }
    }

    /// Glow amount 0-255 for a held or fading key.
    fn glow(&self, position: usize, now_ms: u32) -> u8 {
        let bit = 1u64 << position;
        if self.held_keys & bit != 0 {
            return 255;
        }
        if self.fading_keys & bit == 0 {
            return 0;
        }
        let fade_ms = self.config.keypress.duration_ms.max(1) as u32;
        let since_release = now_ms.wrapping_sub(self.released_at_ms[position]);
        if since_release >= fade_ms {
            0
        } else {
            (255 - since_release * 255 / fade_ms) as u8
        }
    }

    /// How far along the animation's direction a key sits (tenths of a key), and the
    /// length of that path.
    fn sweep_progress(&self, kind: Animation, position: usize) -> (i32, i32) {
        let x = self.config.key_x[position] as i32;
        match kind {
            Animation::PowerOn => {
                let left = self.keyboard_left_x as i32;
                (x - left, (self.keyboard_right_x as i32 - left).max(1))
            }
            _ => {
                let inner = self.inner_x as i32;
                let span = (inner - self.outer_x as i32).abs().max(1);
                ((x - inner).abs(), span)
            }
        }
    }

    /// The sweep: a bright band runs along the path; keys it has not reached yet are dark,
    /// keys it has passed show their normal colour.
    fn sweep(&self, kind: Animation, position: usize, elapsed_ms: u32, duration_ms: u32, base: Rgb, color: Rgb) -> Rgb {
        let (progress, span) = self.sweep_progress(kind, position);
        let front = -SWEEP_BAND + (elapsed_ms as i64 * (span + 2 * SWEEP_BAND) as i64 / duration_ms as i64) as i32;
        let behind_front = front - progress;
        if behind_front < 0 {
            Rgb::BLACK
        } else if behind_front < SWEEP_BAND {
            base.lerp(color, (255 - behind_front * 255 / SWEEP_BAND) as u8)
        } else {
            base
        }
    }

    /// The gauge: this half's battery % of its keys light up from the inner edge outwards.
    fn gauge(&self, position: usize, elapsed_ms: u32, duration_ms: u32, color: Rgb) -> Rgb {
        let leds = self.config.leds(self.side);
        let percent = self.battery_percent.unwrap_or(0) as usize;
        let lit_keys = (percent * leds.len() + 50) / 100;
        let lit_keys = if percent > 0 { lit_keys.max(1) } else { 0 };
        let shown_keys = lit_keys * (elapsed_ms.min(GAUGE_FILL_MS) as usize) / GAUGE_FILL_MS as usize;
        // rank of this key from the inner edge (column by column, top to bottom)
        let order = |p: usize| {
            (
                self.sweep_progress(Animation::BatteryGauge, p).0,
                p / self.config.cols as usize,
            )
        };
        let rank = leds
            .iter()
            .filter(|&&other| order(other as usize) < order(position))
            .count();
        if rank >= shown_keys {
            return Rgb::BLACK;
        }
        let left_ms = duration_ms.saturating_sub(elapsed_ms);
        if left_ms < GAUGE_FADE_MS {
            color.scale((left_ms * 255 / GAUGE_FADE_MS) as u8)
        } else {
            color
        }
    }

    /// Render this half's LEDs into `out` (one entry per LED in chain order).
    pub fn render(&mut self, now_ms: u32, out: &mut [Rgb]) -> Frame {
        self.dirty = false;
        let leds = self.config.leds(self.side);
        let count = leds.len().min(out.len());

        if self.test_mode {
            let step = (now_ms / 300) as usize % count.max(1);
            for (i, &position) in leds.iter().enumerate().take(count) {
                out[i] = if self.held_keys & (1 << position) != 0 {
                    Rgb::WHITE
                } else if i == step {
                    Rgb::RED
                } else {
                    Rgb::new(0, 0, 40)
                };
            }
            return self.finish(&mut out[..count], Some(FRAME_MS), TEST_BRIGHTNESS_PERCENT);
        }

        // finished glows and animations
        for position in 0..MAX_POSITIONS {
            if self.fading_keys & (1 << position) != 0 && self.glow(position, now_ms) == 0 {
                self.fading_keys &= !(1 << position);
            }
        }
        let shared_now = self.shared_time(now_ms);
        let animation = self.animation.and_then(|running| {
            let style = self.style(running.kind);
            let elapsed = shared_now.wrapping_sub(running.start_ms);
            // a start in the future (a clock correction) counts as just started
            let elapsed = if elapsed > u32::MAX / 2 { 0 } else { elapsed };
            (elapsed < style.duration_ms as u32).then_some((running.kind, elapsed, style))
        });
        if animation.is_none() {
            self.animation = None;
        }

        let settings = self.settings;
        let keys_visible =
            settings.enabled && !self.idle && !self.asleep && !(settings.battery_saver && self.layer == 0);
        for (i, &position) in leds.iter().enumerate().take(count) {
            let position = position as usize;
            let mut color = Rgb::BLACK;
            if keys_visible {
                color = self.key_color(position);
                let glow = self.glow(position, now_ms);
                if glow > 0 {
                    color = color.lerp(self.config.keypress.color, glow);
                }
            }
            if let Some((kind, elapsed, style)) = animation {
                let duration = style.duration_ms.max(1) as u32;
                color = match kind {
                    Animation::BatteryGauge => self.gauge(position, elapsed, duration, style.color),
                    _ => self.sweep(kind, position, elapsed, duration, color, style.color),
                };
            }
            out[i] = color;
        }

        let animating = animation.is_some() || (keys_visible && self.fading_keys != 0);
        self.finish(
            &mut out[..count],
            animating.then_some(FRAME_MS),
            settings.brightness_percent,
        )
    }

    /// Brightness, gamma, current cap.
    fn finish(&self, out: &mut [Rgb], next_frame_ms: Option<u32>, brightness_percent: u8) -> Frame {
        let mut channel_sum: u32 = 0;
        for color in out.iter_mut() {
            *color = color.percent(brightness_percent).gamma();
            channel_sum += color.channel_sum();
        }
        let mut current_ma = channel_sum * LED_CHANNEL_MA / 255;
        let cap_ma = self.config.max_current_ma as u32;
        if current_ma > cap_ma {
            let factor = (cap_ma * 255 / current_ma) as u8;
            channel_sum = 0;
            for color in out.iter_mut() {
                *color = color.scale(factor);
                channel_sum += color.channel_sum();
            }
            current_ma = channel_sum * LED_CHANNEL_MA / 255;
        }
        Frame {
            next_frame_ms,
            lit: channel_sum > 0,
            current_ma: current_ma.min(u16::MAX as u32) as u16,
        }
    }
}
