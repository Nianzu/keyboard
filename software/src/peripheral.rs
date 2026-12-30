//! Right half (peripheral): scans its keys and sends them to the left half.
//! Written with Claude (AI-assisted), per the keybo AI policy.
#![no_main]
#![no_std]

use rmk::macros::rmk_peripheral;

#[rmk_peripheral(id = 0)]
mod keyboard_peripheral {
    /// Charger PGOOD_N on P0.26.
    #[register_processor(run)]
    fn charger_task() -> ::keybo_rmk::charger::Charger {
        ::keybo_rmk::charger::Charger::new(p.P0_26)
    }

    /// Per-key RGB: PWM0 on LED_DIN P0.06, LED rail enable on P0.08.
    #[register_processor(run)]
    fn led_task() -> ::keybo_rmk::led_task::LedTask {
        ::keybo_rmk::led_task::LedTask::peripheral(p.PWM0, p.P0_06, p.P0_08)
    }
}
