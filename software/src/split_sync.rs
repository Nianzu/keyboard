//! Lighting messages between the halves: a small send queue over RMK's split link
//! (`SplitUserTxEvent`, keybo fork). The message format is `keybo_lighting::sync`.
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.
//!
//! Why the queue is slow and can pause: the radio keeps only 3 unsent packets per link, and
//! the Bluetooth host (trouble-host) sends every link's packets through one queue. If a 4th
//! packet waits for the link to the right half, everything behind it waits too, including
//! key reports to the computer. The right half only listens every so often to save power:
//! up to `SEND_GAP` apart while the left half is awake, and up to 1.8 s while it sleeps. So
//! the left half sends at most one message per `SEND_GAP`, and none from sleep until the
//! right half has answered (its `Request` after waking). RMK's own split messages (sleep
//! state, layer) use the other two packets.
//!
//! Publishing never waits. A settings message is stamped with the clock when it goes out,
//! not when it was queued, so the right half's clock offset stays accurate.

use embassy_time::{Duration, Instant};
use keybo_lighting::sync::{self, Message};
use keybo_lighting::Engine;
use rmk::event::{publish_event, SplitUserTxEvent};

/// Gap between split messages: longer than the right half goes without listening while the
/// left half is awake (RMK's awake peripheral latency, 30 link events of 7.5 ms).
const SEND_GAP: Duration = Duration::from_millis(250);
/// Most messages waiting (a full sync is 1 + one per layer).
const QUEUE_LEN: usize = 16;

pub struct Outbox {
    queue: [Message; QUEUE_LEN],
    first: usize,
    len: usize,
    next_send: Instant,
    paused: bool,
}

impl Default for Outbox {
    fn default() -> Outbox {
        Outbox::new()
    }
}

impl Outbox {
    pub fn new() -> Outbox {
        Outbox {
            queue: [Message::Request; QUEUE_LEN],
            first: 0,
            len: 0,
            next_send: Instant::now(),
            paused: false,
        }
    }

    pub fn push(&mut self, message: Message) {
        // a newer message replaces a waiting one of the same kind (and layer)
        for i in 0..self.len {
            let slot = (self.first + i) % QUEUE_LEN;
            if same_kind(&self.queue[slot], &message) {
                self.queue[slot] = message;
                return;
            }
        }
        if self.len == QUEUE_LEN {
            // full: drop the oldest
            self.first = (self.first + 1) % QUEUE_LEN;
            self.len -= 1;
        }
        self.queue[(self.first + self.len) % QUEUE_LEN] = message;
        self.len += 1;
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Hold the waiting messages (they still queue up) until `resume`.
    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn resume(&mut self) {
        self.paused = false;
    }

    /// When the next message may go out, if one is waiting.
    pub fn next_send_time(&self) -> Option<Instant> {
        (self.len > 0 && !self.paused).then_some(self.next_send)
    }

    /// Send the next waiting message if its time has come. `clock_ms` is the left half's
    /// clock now (for settings messages).
    pub fn send_due(&mut self, now: Instant, clock_ms: u32) {
        if self.len == 0 || self.paused || now < self.next_send {
            return;
        }
        let message = match self.queue[self.first] {
            Message::Settings {
                settings,
                idle,
                test_mode,
                ..
            } => Message::Settings {
                settings,
                idle,
                test_mode,
                clock_ms,
            },
            other => other,
        };
        publish_event(SplitUserTxEvent(message.encode()));
        self.first = (self.first + 1) % QUEUE_LEN;
        self.len -= 1;
        self.next_send = now + SEND_GAP;
    }
}

fn same_kind(a: &Message, b: &Message) -> bool {
    match (a, b) {
        (Message::Categories { layer: a, .. }, Message::Categories { layer: b, .. }) => a == b,
        _ => core::mem::discriminant(a) == core::mem::discriminant(b),
    }
}

/// The left half's settings, idle and test state (its clock is added when it is sent).
pub fn settings_message(engine: &Engine) -> Message {
    Message::Settings {
        settings: engine.settings().to_bytes(),
        idle: engine.is_idle(),
        test_mode: engine.test_mode(),
        clock_ms: 0,
    }
}

/// The right half's key categories of one layer.
pub fn categories_message(engine: &Engine, layer: u8) -> Message {
    Message::Categories {
        layer,
        packed: sync::pack_categories(engine.config(), engine.categories(layer)),
    }
}

/// Everything the right half needs: settings and every layer's categories.
pub fn push_full_sync(outbox: &mut Outbox, engine: &Engine) {
    outbox.push(settings_message(engine));
    for layer in 0..engine.config().num_layers {
        outbox.push(categories_message(engine, layer));
    }
}
