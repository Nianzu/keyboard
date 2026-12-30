//! The charger's PGOOD_N pin (P0.26, open drain: low = USB power present), published to
//! [`crate::shared::ON_USB`].
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.
//!
//! The task sleeps on a pin-change wake (the nRF's low-power pin sense), so it costs nothing
//! between plug-ins. After a change it waits for the (magnetic) connector to settle and
//! reads again.

use embassy_nrf::gpio::{Input, Pin, Pull};
use embassy_nrf::Peri;
use embassy_time::{Duration, Timer};
use rmk::core_traits::Runnable;

use crate::shared::ON_USB;

/// How long the connector may bounce after plugging in or out.
const SETTLE: Duration = Duration::from_millis(200);

pub struct Charger {
    pgood_n: Input<'static>,
}

impl Charger {
    pub fn new(pgood_n: Peri<'static, impl Pin>) -> Charger {
        Charger {
            pgood_n: Input::new(pgood_n, Pull::Up),
        }
    }
}

impl Runnable for Charger {
    async fn run(&mut self) -> ! {
        let on_usb = ON_USB.sender();
        loop {
            let usb_power = self.pgood_n.is_low();
            on_usb.send_if_modified(|current| {
                let changed = *current != Some(usb_power);
                *current = Some(usb_power);
                changed
            });
            // wait for the level opposite to the one just published, so no change is missed
            if usb_power {
                self.pgood_n.wait_for_high().await;
            } else {
                self.pgood_n.wait_for_low().await;
            }
            Timer::after(SETTLE).await;
        }
    }
}
