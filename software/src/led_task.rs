//! The LED task: RMK events in, LEDs out, on both halves.
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.
//!
//! Two loops share the state, joined in one task:
//!
//! * [`receive_events`] only takes events off RMK's channels and updates the state. It never
//!   waits on anything else. RMK waits for every subscriber to have room before it handles
//!   the next key, so this loop is what keeps the LEDs from ever delaying a key press.
//! * [`draw_and_send`] draws frames, sends messages to the other half, saves the settings
//!   and runs the timers. It may wait (LED data, flash) without holding up the first loop.
//!
//! The left half (central) owns the settings, the keymap and the idle timer, and sends the
//! right half what it needs (`split_sync`). Each half reacts to its own charger and battery.
//! While idle or asleep there are no timers: only an event wakes the task.

use core::cell::RefCell;
use core::sync::atomic::Ordering;

use embassy_futures::select::{select, select4, Either, Either4};
use embassy_nrf::gpio::Pin;
use embassy_nrf::pwm::Instance;
use embassy_nrf::Peri;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{with_timeout, Duration, Instant, Timer};
use keybo_lighting::categorize::categorize;
use keybo_lighting::sync::{self, Message, MESSAGE_LEN};
use keybo_lighting::{Engine, Rgb, Settings, Side, MAX_LAYERS, MAX_LEDS, MAX_POSITIONS};
use rmk::core_traits::Runnable;
use rmk::event::{
    ActionEvent, BatteryStatusEvent, CentralConnectedEvent, EventSubscriber, KeyboardEvent, KeyboardEventPos,
    LayerChangeEvent, PeripheralConnectedEvent, SleepStateEvent, SplitUserRxEvent, SubscribableEvent,
};
use rmk::keymap::KeyMap;
use rmk::types::action::{Action, LightAction};
use rmk::types::battery::BatteryStatus;

use crate::shared::{KEY_PRESSES, ON_USB, SETTINGS_SLOT};
use crate::sk6812::Sk6812;
use crate::split_sync::{self, Outbox};

// `LIGHTING`: the config generated from lighting.toml by build.rs
include!(concat!(env!("OUT_DIR"), "/lighting_config.rs"));

/// `User8` = `@battery_gauge` in keyboard.toml.
const BATTERY_GAUGE_KEY: u8 = 8;
/// The left half re-reads the keymap this often while awake (picks up Vial edits).
const KEYMAP_SCAN_EVERY: Duration = Duration::from_secs(1);
/// Wait after the link comes up before asking for a sync (RMK's split driver subscribes first).
const LINK_SETTLE: Duration = Duration::from_millis(700);
/// Save the settings this long after the last change (flash wear).
const SAVE_DELAY: Duration = Duration::from_secs(3);
/// Shortest gap between frames when events arrive quickly.
const MIN_FRAME_GAP: Duration = Duration::from_millis(8);
/// A key press can end idle and sleep at once; wake only once.
const WAKE_DEBOUNCE: Duration = Duration::from_millis(300);
const BRIGHTNESS_STEP_PERCENT: u8 = 10;
/// SK6812MINI-E standby current per LED while the rail is on, mA.
const LED_STANDBY_MA: u16 = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Central,
    Peripheral,
}

/// One RMK event (or a message from our own tasks).
enum Event {
    Key(KeyboardEvent),
    Layer(u8),
    Sleep(bool),
    Action(ActionEvent),
    FromOtherHalf([u8; MESSAGE_LEN]),
    Link(bool),
    Battery(BatteryStatus),
    OnUsb(bool),
}

struct State<'k, 'm> {
    role: Role,
    engine: Engine,
    /// Left half only: the live keymap, for the key categories.
    keymap: Option<&'k KeyMap<'m>>,
    outbox: Outbox,
    linked: bool,
    last_key_press: Instant,
    last_wake: Option<Instant>,
    /// Left half: next keymap read (only while awake).
    keymap_scan_at: Instant,
    /// Right half: ask the left half for a sync at this time.
    sync_request_at: Option<Instant>,
    save_at: Option<Instant>,
    /// The engine asked for a frame at this time (it is animating).
    frame_at: Option<Instant>,
    /// Left half: the fast split link is requested.
    fast_link: bool,
    /// Estimated LED current of the last frame, standby included; 0 = rail off.
    led_ma: u16,
}

pub struct LedTask<'k, 'm> {
    state: RefCell<State<'k, 'm>>,
    strip: Sk6812,
    /// The event loop tells the drawing loop that something changed.
    changed: Signal<NoopRawMutex, ()>,
}

impl<'k, 'm> LedTask<'k, 'm> {
    /// Left half: reads the keymap for the key colours and handles the lighting keys.
    pub fn central<T: Instance>(
        keymap: &'k KeyMap<'m>,
        pwm: Peri<'static, T>,
        data_pin: Peri<'static, impl Pin>,
        rail_enable_pin: Peri<'static, impl Pin>,
    ) -> Self {
        Self::new(Role::Central, Some(keymap), pwm, data_pin, rail_enable_pin)
    }

    fn new<T: Instance>(
        role: Role,
        keymap: Option<&'k KeyMap<'m>>,
        pwm: Peri<'static, T>,
        data_pin: Peri<'static, impl Pin>,
        rail_enable_pin: Peri<'static, impl Pin>,
    ) -> Self {
        let side = if role == Role::Central { Side::Left } else { Side::Right };
        let now = Instant::now();
        let mut outbox = Outbox::new();
        if role == Role::Central {
            outbox.pause(); // until the right half asks for its first sync
        }
        let state = State {
            role,
            engine: Engine::new(&LIGHTING, side),
            keymap,
            outbox,
            linked: false,
            last_key_press: now,
            last_wake: None,
            keymap_scan_at: now,
            sync_request_at: None,
            save_at: None,
            frame_at: None,
            fast_link: false,
            led_ma: 0,
        };
        LedTask {
            state: RefCell::new(state),
            strip: Sk6812::new(pwm, data_pin, rail_enable_pin),
            changed: Signal::new(),
        }
    }
}

impl LedTask<'static, 'static> {
    /// Right half: what it shows comes from the left half, plus its own keys, charger and battery.
    pub fn peripheral<T: Instance>(
        pwm: Peri<'static, T>,
        data_pin: Peri<'static, impl Pin>,
        rail_enable_pin: Peri<'static, impl Pin>,
    ) -> Self {
        Self::new(Role::Peripheral, None, pwm, data_pin, rail_enable_pin)
    }
}

fn millis(time: Instant) -> u32 {
    time.as_millis() as u32
}

fn earliest(times: &[Option<Instant>]) -> Option<Instant> {
    times.iter().flatten().min().copied()
}

impl Runnable for LedTask<'_, '_> {
    async fn run(&mut self) -> ! {
        let LedTask { state, strip, changed } = self;
        let state = &*state;
        match select(receive_events(state, changed), draw_and_send(state, strip, changed)).await {
            Either::First(never) | Either::Second(never) => never,
        }
    }
}

/// Take events off RMK's channels as fast as they come. Never waits on anything else.
async fn receive_events(state: &RefCell<State<'_, '_>>, changed: &Signal<NoopRawMutex, ()>) -> ! {
    let role = state.borrow().role;
    let mut keys = KeyboardEvent::subscriber();
    let mut layers = LayerChangeEvent::subscriber();
    let mut sleep = SleepStateEvent::subscriber();
    let mut from_other_half = SplitUserRxEvent::subscriber();
    let mut battery = BatteryStatusEvent::subscriber();
    let mut on_usb = ON_USB.receiver().expect("ON_USB has a receiver slot for the LED task");
    // left half only: lighting and battery-gauge keys, and the link to the right half
    let mut actions = (role == Role::Central).then(ActionEvent::subscriber);
    let mut right_half_link = (role == Role::Central).then(PeripheralConnectedEvent::subscriber);
    // right half only: the link to the left half
    let mut left_half_link = (role == Role::Peripheral).then(CentralConnectedEvent::subscriber);

    loop {
        let keyboard_events = select4(keys.next_event(), layers.next_event(), sleep.next_event(), async {
            match actions.as_mut() {
                Some(actions) => actions.next_event().await,
                None => core::future::pending().await,
            }
        });
        let other_events = select4(
            from_other_half.next_event(),
            async {
                match (right_half_link.as_mut(), left_half_link.as_mut()) {
                    (Some(link), _) => link.next_event().await.connected,
                    (_, Some(link)) => link.next_event().await.connected,
                    _ => core::future::pending().await,
                }
            },
            battery.next_event(),
            on_usb.changed(),
        );
        let event = match select(keyboard_events, other_events).await {
            Either::First(Either4::First(key)) => Event::Key(key),
            Either::First(Either4::Second(layer)) => Event::Layer(layer.0),
            Either::First(Either4::Third(asleep)) => Event::Sleep(asleep.0),
            Either::First(Either4::Fourth(action)) => Event::Action(action),
            Either::Second(Either4::First(message)) => Event::FromOtherHalf(message.data),
            Either::Second(Either4::Second(linked)) => Event::Link(linked),
            Either::Second(Either4::Third(status)) => Event::Battery(status.0),
            Either::Second(Either4::Fourth(usb_power)) => Event::OnUsb(usb_power),
        };
        state.borrow_mut().handle(event, Instant::now());
        changed.signal(());
    }
}

/// Draw frames, send split messages, save settings and run the timers.
async fn draw_and_send(state: &RefCell<State<'_, '_>>, strip: &mut Sk6812, changed: &Signal<NoopRawMutex, ()>) -> ! {
    // saved settings first (the storage task answers within ms; never wait forever)
    if state.borrow().role == Role::Central {
        match with_timeout(Duration::from_secs(2), rmk::storage::read_user_data(SETTINGS_SLOT)).await {
            Ok(Some(record)) => {
                if let Some(settings) = sync::parse_settings_record(&LIGHTING, &record) {
                    state.borrow_mut().engine.set_settings(settings);
                }
            }
            Ok(None) => {}
            Err(_) => log::warn!("leds: storage did not answer, using lighting.toml settings"),
        }
    }
    state.borrow_mut().wake(Instant::now()); // the power-on sweep
    log::info!(
        "leds: {} LEDs, config {:#x}",
        LIGHTING.leds(state.borrow().engine.side()).len(),
        LIGHTING.hash
    );

    let mut pixels = [Rgb::BLACK; MAX_LEDS];
    let mut last_frame = Instant::from_ticks(0);
    loop {
        let deadline = state.borrow().next_deadline(last_frame).unwrap_or(Instant::MAX);
        select(changed.wait(), Timer::at(deadline)).await;
        let now = Instant::now();

        let settings_to_save = state.borrow_mut().run_timers(now);
        if let Some(settings) = settings_to_save {
            rmk::storage::write_user_data(SETTINGS_SLOT, sync::settings_record(&LIGHTING, &settings)).await;
        }

        let frame = state.borrow_mut().render_if_due(now, last_frame, &mut pixels);
        if let Some((led_count, lit)) = frame {
            last_frame = now;
            strip.show(&pixels[..led_count], lit).await;
        }
    }
}

impl State<'_, '_> {
    // ------------------------------------------------------------------ events

    fn handle(&mut self, event: Event, now: Instant) {
        let now_ms = millis(now);
        match event {
            Event::Key(key) => self.on_key(key, now),
            Event::Layer(layer) => self.engine.set_layer(layer),
            Event::Sleep(asleep) => {
                let woke_up = self.engine.is_asleep() && !asleep;
                self.engine.set_asleep(asleep);
                match self.role {
                    // the link to the right half is slow now: send nothing until it asks (split_sync)
                    Role::Central if asleep => self.outbox.pause(),
                    Role::Central if woke_up => self.wake(now),
                    // the left half woke (its wake message follows): ask for a sync, which also
                    // tells the left half that this half is listening again
                    Role::Peripheral if !asleep && self.linked => self.outbox.push(Message::Request),
                    _ => {}
                }
            }
            Event::Action(action) => {
                if action.keyboard_event.pressed {
                    self.on_action(action.action, now);
                }
            }
            Event::FromOtherHalf(bytes) => {
                if let Some(message) = Message::decode(&bytes) {
                    self.on_message(message, now);
                }
            }
            Event::Link(linked) => {
                self.linked = linked;
                if !linked {
                    self.outbox.clear();
                }
                if self.role == Role::Central {
                    self.outbox.pause(); // until the right half asks for a sync
                }
                self.sync_request_at = (linked && self.role == Role::Peripheral).then_some(now + LINK_SETTLE);
            }
            Event::Battery(status) => {
                if let BatteryStatus::Available {
                    level: Some(percent), ..
                } = status
                {
                    self.engine.set_battery_percent(percent, now_ms);
                }
            }
            Event::OnUsb(usb_power) => self.engine.set_on_usb(usb_power, now_ms),
        }
        self.update_link_speed();
    }

    fn on_key(&mut self, event: KeyboardEvent, now: Instant) {
        let KeyboardEventPos::Key(key) = event.pos else { return };
        // the left half sees whole-keyboard columns, the right half its own: shift those
        let col = match self.role {
            Role::Central => key.col,
            Role::Peripheral => key.col + LIGHTING.split_col,
        };
        if key.row < LIGHTING.rows && col < LIGHTING.cols {
            self.engine
                .key(LIGHTING.position(key.row, col), event.pressed, millis(now));
        }
        if event.pressed {
            let on_this_half = self.role == Role::Peripheral || col < LIGHTING.split_col;
            if on_this_half {
                KEY_PRESSES.fetch_add(1, Ordering::Relaxed);
            }
            self.last_key_press = now;
            // ends idle; on the right half too, so its own keys light it without waiting for the left half
            if self.engine.is_idle() {
                self.engine.set_idle(false);
                self.wake(now);
            }
        }
    }

    /// Power-up or waking: play the sweep (or the low-battery wave). The left half sends the
    /// right half the sweep's start and its settings (after sleep, once the right half asks).
    fn wake(&mut self, now: Instant) {
        if self.last_wake.is_some_and(|t| now - t < WAKE_DEBOUNCE) {
            return;
        }
        self.last_wake = Some(now);
        let start_ms = self.engine.shared_time(millis(now));
        self.engine.wake(start_ms);
        self.keymap_scan_at = now;
        if self.role == Role::Central && self.linked {
            self.outbox.push(Message::Wake { start_ms });
            self.outbox.push(split_sync::settings_message(&self.engine));
        }
    }

    /// Left half: lighting keys and the battery gauge key.
    fn on_action(&mut self, action: Action, now: Instant) {
        match action {
            Action::Light(light) => self.on_light_key(light, now),
            Action::User(BATTERY_GAUGE_KEY) => {
                self.engine.show_battery_gauge(millis(now));
                if self.linked {
                    self.outbox.push(Message::BatteryGauge);
                }
            }
            _ => {}
        }
    }

    fn on_light_key(&mut self, light: LightAction, now: Instant) {
        let mut settings = self.engine.settings();
        match light {
            LightAction::RgbTog => settings.enabled = !settings.enabled,
            LightAction::RgbVai | LightAction::BacklightUp => {
                settings.brightness_percent = (settings.brightness_percent + BRIGHTNESS_STEP_PERCENT).min(100);
                settings.enabled = true;
            }
            LightAction::RgbVad | LightAction::BacklightDown => {
                settings.brightness_percent = settings
                    .brightness_percent
                    .saturating_sub(BRIGHTNESS_STEP_PERCENT)
                    .max(BRIGHTNESS_STEP_PERCENT);
                settings.enabled = true;
            }
            LightAction::BacklightToggle => {
                settings.battery_saver = !settings.battery_saver;
                settings.enabled = true;
            }
            LightAction::RgbModeRgbtest => {
                let on = !self.engine.test_mode();
                self.engine.set_test_mode(on);
                log::info!("leds: LED test {}", if on { "on" } else { "off" });
                self.send_settings();
                return;
            }
            _ => return,
        }
        if settings == self.engine.settings() {
            return;
        }
        let Settings {
            enabled,
            brightness_percent,
            battery_saver,
        } = settings;
        log::info!("leds: on {enabled}, brightness {brightness_percent}%, battery saver {battery_saver}");
        self.engine.set_settings(settings);
        self.save_at = Some(now + SAVE_DELAY);
        self.send_settings();
    }

    fn on_message(&mut self, message: Message, now: Instant) {
        let now_ms = millis(now);
        match (self.role, message) {
            (Role::Central, Message::Request) => {
                split_sync::push_full_sync(&mut self.outbox, &self.engine);
                // the right half just spoke, so it is listening (unless this half sleeps)
                if !self.engine.is_asleep() {
                    self.outbox.resume();
                }
            }
            (
                Role::Peripheral,
                Message::Settings {
                    settings,
                    idle,
                    test_mode,
                    clock_ms,
                },
            ) => {
                self.engine.set_clock_offset(clock_ms.wrapping_sub(now_ms));
                self.engine.set_settings(Settings::from_bytes(settings));
                self.engine.set_idle(idle);
                self.engine.set_test_mode(test_mode);
            }
            (Role::Peripheral, Message::Categories { layer, packed }) => {
                if (layer as usize) < MAX_LAYERS {
                    let mut categories = *self.engine.categories(layer);
                    sync::unpack_categories(&LIGHTING, &packed, &mut categories);
                    self.engine.set_layer_categories(layer, &categories);
                }
            }
            (Role::Peripheral, Message::Wake { start_ms }) => {
                self.engine.set_idle(false);
                self.engine.wake(start_ms);
            }
            (Role::Peripheral, Message::BatteryGauge) => self.engine.show_battery_gauge(now_ms),
            _ => {}
        }
    }

    fn send_settings(&mut self) {
        if self.role == Role::Central && self.linked {
            self.outbox.push(split_sync::settings_message(&self.engine));
        }
    }

    // ------------------------------------------------------------------ timers

    fn awake(&self) -> bool {
        !self.engine.is_idle() && !self.engine.is_asleep()
    }

    /// The left half times out idle; the right half only when it is on its own.
    fn idle_timeout_at(&self) -> Option<Instant> {
        let runs_own_timer = self.role == Role::Central || !self.linked;
        let timeout_ms = LIGHTING.idle_timeout_ms;
        (runs_own_timer && timeout_ms > 0 && !self.engine.is_idle())
            .then(|| self.last_key_press + Duration::from_millis(timeout_ms as u64))
    }

    fn next_deadline(&self, last_frame: Instant) -> Option<Instant> {
        let frame = if self.engine.dirty() {
            Some(last_frame + MIN_FRAME_GAP)
        } else {
            self.frame_at
        };
        let keymap_scan = (self.role == Role::Central && self.awake()).then_some(self.keymap_scan_at);
        earliest(&[
            frame,
            self.outbox.next_send_time(),
            self.save_at,
            self.sync_request_at,
            self.idle_timeout_at(),
            keymap_scan,
        ])
    }

    /// Everything that runs on a deadline. Returns the settings to save, if it is time.
    fn run_timers(&mut self, now: Instant) -> Option<Settings> {
        if self.idle_timeout_at().is_some_and(|t| now >= t) {
            self.engine.set_idle(true);
            self.send_settings();
        }
        if self.role == Role::Central && self.awake() && now >= self.keymap_scan_at {
            self.keymap_scan_at = now + KEYMAP_SCAN_EVERY;
            self.scan_keymap();
        }
        if self.sync_request_at.is_some_and(|t| now >= t) {
            self.sync_request_at = None;
            self.outbox.push(Message::Request);
        }
        self.outbox.send_due(now, millis(now));
        self.update_link_speed();
        if self.save_at.is_some_and(|t| now >= t) {
            self.save_at = None;
            return Some(self.engine.settings());
        }
        None
    }

    /// Left half: key categories from the live keymap; changed layers go to the right half.
    fn scan_keymap(&mut self) {
        let Some(keymap) = self.keymap else { return };
        for layer in 0..LIGHTING.num_layers {
            let mut categories = [0u8; MAX_POSITIONS];
            for row in 0..LIGHTING.rows {
                for col in 0..LIGHTING.cols {
                    let position = LIGHTING.position(row, col);
                    if LIGHTING.present & (1 << position) != 0 {
                        categories[position] = categorize(keymap.action_at_pos(layer as usize, row, col)) as u8;
                    }
                }
            }
            if self.engine.set_layer_categories(layer, &categories) && self.linked {
                self.outbox.push(split_sync::categories_message(&self.engine, layer));
            }
        }
    }

    /// Left half: the fast split link while keys are in use and the LEDs are on, RMK's default
    /// otherwise. Only the lighting needs it: the right half sends its keys at once either way.
    fn update_link_speed(&mut self) {
        if self.role != Role::Central {
            return;
        }
        let lighting_on = self.engine.settings().enabled;
        let fast = LIGHTING.active_link_latency.is_some() && self.linked && self.awake() && lighting_on;
        if fast != self.fast_link {
            self.fast_link = fast;
            rmk::split::set_split_awake_latency(if fast { LIGHTING.active_link_latency } else { None });
        }
    }

    // ------------------------------------------------------------------ frames

    /// Render a frame if one is due (and the minimum gap has passed). Returns the LED count
    /// and whether anything is lit.
    fn render_if_due(
        &mut self,
        now: Instant,
        last_frame: Instant,
        pixels: &mut [Rgb; MAX_LEDS],
    ) -> Option<(usize, bool)> {
        let due = self.engine.dirty() || self.frame_at.is_some_and(|t| now >= t);
        if !due || now < last_frame + MIN_FRAME_GAP {
            return None;
        }
        let led_count = LIGHTING.leds(self.engine.side()).len().min(MAX_LEDS);
        let frame = self.engine.render(millis(now), &mut pixels[..led_count]);
        self.frame_at = frame.next_frame_ms.map(|ms| now + Duration::from_millis(ms as u64));
        self.led_ma = if frame.lit {
            frame.current_ma + LED_STANDBY_MA * led_count as u16
        } else {
            0
        };
        Some((led_count, frame.lit))
    }
}
