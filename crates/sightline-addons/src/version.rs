//! An add-on's version: two or three whole numbers, `0.2` or `0.2.1`.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub [u32; 3]);

impl Version {
    /// `0.2`, `0.2.1`. Nothing else: no `v`, no `-beta`.
    pub fn parse(s: &str) -> Option<Version> {
        let mut out = [0; 3];
        let mut n = 0;
        for part in s.split('.') {
            let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            *out.get_mut(n).filter(|_| digits)? = part.parse().ok()?;
            n += 1;
        }
        (n >= 2).then_some(Version(out))
    }

    /// A release tag: a version with or without a `v` before it.
    pub fn from_tag(tag: &str) -> Option<Version> {
        Self::parse(tag.strip_prefix('v').unwrap_or(tag))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")
    }
}

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Version::parse(&s).ok_or_else(|| {
            serde::de::Error::custom(format!("{s:?} isn't a version like 0.2 or 0.2.1"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_and_compare() {
        assert_eq!(Version::parse("0.2"), Some(Version([0, 2, 0])));
        assert!(Version::parse("0.10.0") > Version::parse("0.9.9"));
        assert_eq!(Version::from_tag("v1.2.3"), Some(Version([1, 2, 3])));
        for bad in [
            "",
            "1",
            "1.",
            ".1",
            "1.2.3.4",
            "1.2-beta",
            "v1.2",
            "1.+2",
            "1. 2",
            "99999999999.1",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }
}
