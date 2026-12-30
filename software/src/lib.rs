//! keybo firmware library: the tasks both halves run next to RMK.
//! Written with Claude (AI-assisted), per the keybo AI policy.
//!
//! * `charger`: watches the charger pin.
//! * `led_task`: key colours and animations; `split_sync` carries its messages to the right half.
//! * `power_log`: time asleep / idle / typing / with LEDs per battery charge, over USB serial.
//! * `shared`: what these tasks tell each other.
#![no_std]

pub mod charger;
pub mod led_task;
pub mod shared;
pub mod sk6812;
pub mod split_sync;
