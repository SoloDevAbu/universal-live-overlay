//! Overlay refresh rates.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Refresh rates an overlay can be limited to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum RefreshRate {
    Fps15,
    #[default]
    Fps30,
    Fps60,
}

impl RefreshRate {
    pub const ALL: [RefreshRate; 3] = [Self::Fps15, Self::Fps30, Self::Fps60];

    pub const fn fps(self) -> u32 {
        match self {
            Self::Fps15 => 15,
            Self::Fps30 => 30,
            Self::Fps60 => 60,
        }
    }

    /// Minimum time between two presented frames.
    pub const fn frame_interval(self) -> Duration {
        Duration::from_nanos(1_000_000_000 / self.fps() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_interval_matches_fps() {
        assert_eq!(RefreshRate::Fps60.frame_interval().as_micros(), 16_666);
        assert_eq!(RefreshRate::Fps30.frame_interval().as_micros(), 33_333);
        assert_eq!(RefreshRate::Fps15.frame_interval().as_micros(), 66_666);
    }

    #[test]
    fn serializes_as_camel_case() {
        let json = serde_json::to_string(&RefreshRate::Fps60).expect("serialize");
        assert_eq!(json, "\"fps60\"");
        for rate in RefreshRate::ALL {
            let text = serde_json::to_string(&rate).expect("serialize");
            let back: RefreshRate = serde_json::from_str(&text).expect("deserialize");
            assert_eq!(back, rate);
        }
    }
}
