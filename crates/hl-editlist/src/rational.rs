use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A time value in seconds, represented as `value / rate`.
///
/// This follows OTIO RationalTime's precision model: JSON may carry exact
/// frame-boundary times such as `1/60` without binary floating point rounding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RationalTime {
    pub value: i64,
    pub rate: i64,
}

impl Default for RationalTime {
    fn default() -> Self {
        Self::ZERO
    }
}

impl RationalTime {
    pub const ZERO: Self = Self { value: 0, rate: 1 };

    pub const fn new(value: i64, rate: i64) -> Self {
        Self { value, rate }
    }

    pub fn seconds(self) -> f64 {
        self.value as f64 / self.rate as f64
    }

    pub fn is_negative(self) -> bool {
        self.value < 0
    }

    pub fn is_zero(self) -> bool {
        self.value == 0
    }

    pub fn is_positive(self) -> bool {
        self.value > 0
    }

    pub fn is_valid(self) -> bool {
        self.rate > 0
    }

    pub fn milliseconds(ms: i64) -> Self {
        Self::new(ms, 1000)
    }
}

/// A frame rate as `num / den` frames per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RationalRate {
    pub num: u32,
    pub den: u32,
}

impl RationalRate {
    pub const FPS_60: Self = Self { num: 60, den: 1 };

    pub const fn new(num: u32, den: u32) -> Self {
        Self { num, den }
    }

    pub fn fps(self) -> f64 {
        self.num as f64 / self.den as f64
    }

    pub fn is_valid(self) -> bool {
        self.num > 0 && self.den > 0
    }
}
