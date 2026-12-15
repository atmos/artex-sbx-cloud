//! Durations as people write them on a command line and in config: `45s`, `90m`, `4h`,
//! `2h30m`, `1d`. A bare number is refused, because "--timeout 4" could mean anything.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// A length of time in whole seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Dur(pub u64);

impl Dur {
    pub fn secs(self) -> u64 {
        self.0
    }
}

impl FromStr for Dur {
    type Err = String;

    fn from_str(text: &str) -> Result<Dur, String> {
        let bad = || format!("`{text}` is not a duration (try 90m, 4h or 2h30m)");
        // Nothing needs no unit: "0" is how a setting is turned off.
        if text == "0" {
            return Ok(Dur(0));
        }
        let mut total: u64 = 0;
        let mut digits = String::new();
        let mut parts = 0;
        for c in text.chars() {
            if c.is_ascii_digit() {
                digits.push(c);
                continue;
            }
            let unit: u64 = match c {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                'd' => 86400,
                _ => return Err(bad()),
            };
            let count: u64 = digits.parse().map_err(|_| bad())?;
            total = count
                .checked_mul(unit)
                .and_then(|secs| total.checked_add(secs))
                .ok_or_else(bad)?;
            digits.clear();
            parts += 1;
        }
        // Leftover digits mean a number with no unit; no parts means an empty string.
        if !digits.is_empty() || parts == 0 {
            return Err(bad());
        }
        Ok(Dur(total))
    }
}

impl TryFrom<String> for Dur {
    type Error = String;

    fn try_from(text: String) -> Result<Dur, String> {
        text.parse()
    }
}

impl From<Dur> for String {
    fn from(dur: Dur) -> String {
        dur.to_string()
    }
}

impl fmt::Display for Dur {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 {
            return f.write_str("0s");
        }
        let mut left = self.0;
        for (unit, secs) in [('d', 86400), ('h', 3600), ('m', 60), ('s', 1)] {
            if left >= secs {
                write!(f, "{}{unit}", left / secs)?;
                left %= secs;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_prints() {
        for (text, secs) in [
            ("45s", 45),
            ("90m", 5400),
            ("4h", 14400),
            ("2h30m", 9000),
            ("1d", 86400),
            ("0", 0),
            ("0s", 0),
        ] {
            assert_eq!(text.parse::<Dur>().unwrap(), Dur(secs), "{text}");
        }
        assert_eq!(Dur(9000).to_string(), "2h30m");
        assert_eq!(Dur(5400).to_string(), "1h30m");
        assert_eq!(Dur(0).to_string(), "0s");
        assert_eq!(Dur(90061).to_string().parse::<Dur>().unwrap(), Dur(90061));
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        for bad in [
            "",
            "4",
            "h",
            "4x",
            "4 h",
            "-4h",
            "1h30",
            "99999999999999999999d",
        ] {
            assert!(bad.parse::<Dur>().is_err(), "{bad:?}");
        }
    }
}
