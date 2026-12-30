//! SK6812MINI-E chain on PWM0, with the LED boost rail switched by LED_EN.
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.
//!
//! keybo: LED_DIN = P0.06 (through the SN74LV1T125 level shifter to 4.0 V), LED_EN = P0.08
//! (TPS63802 enable, 100k pull-down). With the rail off the 21 LEDs draw nothing; with it
//! on they draw ~1 mA each even when black, so the driver cuts the rail whenever the frame
//! is all black.
//!
//! Bits are PWM periods of 20 ticks at 16 MHz (1.25 us). High time: 0 = 5 ticks (0.31 us),
//! 1 = 10 ticks (0.62 us), inside the SK6812 spec (T0H 0.3 +/- 0.15 us, T1H 0.6 +/- 0.15 us).
//! Bit 15 set = falling-edge polarity, i.e. the pin is high for the first N ticks.

use embassy_nrf::gpio::{Level, Output, OutputDrive, Pin};
use embassy_nrf::pwm::{
    self, Instance, Prescaler, SequenceConfig, SequenceLoad, SequencePwm, SingleSequenceMode, SingleSequencer,
};
use embassy_nrf::Peri;
use embassy_time::Timer;
use keybo_lighting::{Rgb, MAX_LEDS};

const ZERO_BIT: u16 = 0x8000 | 5;
const ONE_BIT: u16 = 0x8000 | 10;
/// Line held low (reset / latch).
const LOW: u16 = 0x8000;
const PWM_WORDS: usize = MAX_LEDS * 24 + 2;
/// Time for the TPS63802 to start and the LEDs to power up.
const RAIL_SETTLE_MS: u64 = 2;

pub struct Sk6812 {
    pwm: SequencePwm<'static>,
    rail_enable: Output<'static>,
    rail_is_on: bool,
    pwm_words: [u16; PWM_WORDS],
}

impl Sk6812 {
    pub fn new<T: Instance>(
        pwm: Peri<'static, T>,
        data_pin: Peri<'static, impl Pin>,
        rail_enable_pin: Peri<'static, impl Pin>,
    ) -> Sk6812 {
        let mut config = pwm::Config::default();
        config.max_duty = 20;
        config.prescaler = Prescaler::Div1;
        config.sequence_load = SequenceLoad::Common;
        config.ch0_idle_level = Level::Low;
        config.ch0_drive = OutputDrive::Standard;
        let Ok(pwm) = SequencePwm::new_1ch(pwm, data_pin, config) else {
            panic!("invalid PWM config"); // only for an invalid config, which this is not
        };
        Sk6812 {
            pwm,
            rail_enable: Output::new(rail_enable_pin, Level::Low, OutputDrive::Standard),
            rail_is_on: false,
            pwm_words: [LOW; PWM_WORDS],
        }
    }

    /// Show `pixels` (chain order). `lit = false` switches the rail off instead.
    pub async fn show(&mut self, pixels: &[Rgb], lit: bool) {
        if !lit {
            if self.rail_is_on {
                self.rail_enable.set_low();
                self.rail_is_on = false;
            }
            return;
        }
        if !self.rail_is_on {
            self.rail_enable.set_high();
            self.rail_is_on = true;
            Timer::after_millis(RAIL_SETTLE_MS).await;
        }
        let count = pixels.len().min(MAX_LEDS);
        for (led, color) in pixels.iter().take(count).enumerate() {
            let grb = (color.g as u32) << 16 | (color.r as u32) << 8 | color.b as u32;
            for bit in 0..24 {
                self.pwm_words[led * 24 + bit] = if grb & (1 << (23 - bit)) != 0 {
                    ONE_BIT
                } else {
                    ZERO_BIT
                };
            }
        }
        let data_words = count * 24;
        self.pwm_words[data_words] = LOW;
        self.pwm_words[data_words + 1] = LOW;
        let sequence = SingleSequencer::new(
            &mut self.pwm,
            &self.pwm_words[..data_words + 2],
            SequenceConfig::default(),
        );
        if sequence.start(SingleSequenceMode::Times(1)).is_ok() {
            // 1.25 us per word, then a margin; the line then sits low (latch, >80 us) until
            // the next frame, which is at least a few ms away.
            Timer::after_micros((data_words as u64 + 2) * 5 / 4 + 60).await;
        }
        // dropping the sequencer stops and disables PWM0, leaving the data line low
        drop(sequence);
    }
}
