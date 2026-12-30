//! Colour helpers, all integer maths (cheap frames, identical results on host and target).
//!
//! Written with Claude (AI-assisted), per the keybo AI policy.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Rgb = Rgb::new(0, 0, 0);
    pub const WHITE: Rgb = Rgb::new(255, 255, 255);
    pub const RED: Rgb = Rgb::new(255, 0, 0);
    pub const YELLOW: Rgb = Rgb::new(255, 200, 0);
    pub const GREEN: Rgb = Rgb::new(0, 255, 40);

    pub const fn new(r: u8, g: u8, b: u8) -> Rgb {
        Rgb { r, g, b }
    }

    pub const fn is_black(&self) -> bool {
        self.r == 0 && self.g == 0 && self.b == 0
    }

    /// Scale by `factor`/255.
    pub const fn scale(self, factor: u8) -> Rgb {
        Rgb::new(mul8(self.r, factor), mul8(self.g, factor), mul8(self.b, factor))
    }

    /// Scale by `percent`/100.
    pub const fn percent(self, percent: u8) -> Rgb {
        let p = if percent > 100 { 100 } else { percent } as u16;
        Rgb::new(
            (self.r as u16 * p / 100) as u8,
            (self.g as u16 * p / 100) as u8,
            (self.b as u16 * p / 100) as u8,
        )
    }

    /// Mix towards `other`: `amount` = 0 gives self, 255 gives other.
    pub const fn lerp(self, other: Rgb, amount: u8) -> Rgb {
        Rgb::new(
            lerp8(self.r, other.r, amount),
            lerp8(self.g, other.g, amount),
            lerp8(self.b, other.b, amount),
        )
    }

    /// Gamma 2.0: what the LED gets for a perceived level. Non-zero stays non-zero.
    pub const fn gamma(self) -> Rgb {
        Rgb::new(gamma8(self.r), gamma8(self.g), gamma8(self.b))
    }

    /// Sum of the three channels (for the current estimate).
    pub const fn channel_sum(&self) -> u32 {
        self.r as u32 + self.g as u32 + self.b as u32
    }
}

const fn mul8(a: u8, b: u8) -> u8 {
    ((a as u16 * b as u16 + 255) >> 8) as u8
}

const fn lerp8(from: u8, to: u8, amount: u8) -> u8 {
    let from = from as i32;
    let to = to as i32;
    (from + (to - from) * amount as i32 / 255) as u8
}

const fn gamma8(x: u8) -> u8 {
    (x as u16 * x as u16).div_ceil(255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamma_keeps_ends() {
        assert_eq!(gamma8(0), 0);
        assert_eq!(gamma8(1), 1);
        assert_eq!(gamma8(255), 255);
        assert!(gamma8(128) < 70);
    }

    #[test]
    fn lerp_and_scale() {
        assert_eq!(Rgb::BLACK.lerp(Rgb::WHITE, 255), Rgb::WHITE);
        assert_eq!(Rgb::WHITE.lerp(Rgb::BLACK, 0), Rgb::WHITE);
        assert_eq!(Rgb::WHITE.scale(255), Rgb::WHITE);
        assert_eq!(Rgb::WHITE.percent(0), Rgb::BLACK);
    }
}
