//! The machine's own limits, set on the machine by whoever it belongs to: how open a terminal may
//! be, how many terminals the room may start for anyone else, and how long a profile may be kept.
//! The bridge never goes past them, whatever the room asks (ADR 0025).

use serde_json::{Value, json};

/// How much a terminal's teammates may do, from least to most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    Watch,
    Suggest,
    Drive,
    Open,
}

impl Access {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(match value.as_str()? {
            "watch" => Self::Watch,
            "suggest" => Self::Suggest,
            "drive" => Self::Drive,
            "open" => Self::Open,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Watch => "watch",
            Self::Suggest => "suggest",
            Self::Drive => "drive",
            Self::Open => "open",
        }
    }
}

/// The largest whole number a JavaScript number holds exactly, which the TypeScript bridge and the
/// room read these numbers as.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

const INVALID: &str = "Invalid local limits: mostOpenAccess is watch, suggest, drive or open, slots a whole number from 0, and longestProfileMs a number above 0.";

#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    pub most_open: Access,
    /// Terminals the room may start at once for anyone but whoever the machine belongs to.
    pub slots: usize,
    /// Longest a profile may be kept, in milliseconds.
    pub longest_profile_ms: f64,
}

impl Limits {
    /// Suggest, two slots and seven days (DEFAULT_LIMITS in packages/bridge/src/config.ts).
    pub fn default_json() -> Value {
        json!({ "mostOpenAccess": "suggest", "slots": 2, "longestProfileMs": 7 * 24 * 60 * 60 * 1000 })
    }

    /// Reads limits as `bridge.json` and the room write them, refusing any the room couldn't take.
    pub fn read(limits: &Value) -> Result<Self, String> {
        let most_open = Access::parse(&limits["mostOpenAccess"]);
        let slots = limits["slots"]
            .as_f64()
            .filter(|n| n.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER).contains(n))
            .and_then(|n| usize::try_from(n as u64).ok());
        let longest = limits["longestProfileMs"]
            .as_f64()
            .filter(|n| n.is_finite() && *n > 0.0);
        match (most_open, slots, longest) {
            (Some(most_open), Some(slots), Some(longest_profile_ms)) => Ok(Self {
                most_open,
                slots,
                longest_profile_ms,
            }),
            _ => Err(INVALID.into()),
        }
    }

    pub fn json(&self) -> Value {
        json!({
            "mostOpenAccess": self.most_open.name(),
            "slots": self.slots,
            "longestProfileMs": js_number(self.longest_profile_ms),
        })
    }
}

/// A number as JavaScript writes it: a whole one without `.0`.
pub fn js_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER {
        json!(n as i64)
    } else {
        json!(n)
    }
}

/// `limits` with the flags of `uplink-bridge limits` applied.
pub fn with_flags(limits: &Value, flags: &[String]) -> Result<Limits, String> {
    let mut changed = limits.clone();
    let mut words = flags.iter();
    while let Some(flag) = words.next() {
        let field = match flag.as_str() {
            "--most-open-access" => "mostOpenAccess",
            "--slots" => "slots",
            "--longest-profile-ms" => "longestProfileMs",
            _ => return Err(crate::LIMITS_USAGE.into()),
        };
        let value = words.next().ok_or(crate::LIMITS_USAGE)?;
        changed[field] = if field == "mostOpenAccess" {
            value.as_str().into()
        } else {
            value
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map_or(Value::Null, Value::Number)
        };
    }
    Limits::read(&changed)
}
