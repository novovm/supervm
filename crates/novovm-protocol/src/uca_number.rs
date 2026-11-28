//! A UCA's immutable first authorization position on its original chain.
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

pub const ORIGIN_DISPLAY_FORMAT_DOMAIN: &[u8] =
    b"novovm:uca-origin-number:v1:1-width02-height-index:escape12-00";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UcaOriginV1 {
    /// Zero identifies the signed genesis identity manifest.
    pub height: u64,
    /// Zero-based transaction index, or the canonical identity rank at genesis.
    pub index: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid canonical UCA position number")]
pub struct InvalidUcaNumber;

impl UcaOriginV1 {
    pub fn to_bytes(self) -> [u8; 12] {
        let mut bytes = [0u8; 12];
        bytes[..8].copy_from_slice(&self.height.to_be_bytes());
        bytes[8..].copy_from_slice(&self.index.to_be_bytes());
        bytes
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, InvalidUcaNumber> {
        let exact: &[u8; 12] = bytes.try_into().map_err(|_| InvalidUcaNumber)?;
        let (height, index) = exact.split_at(8);
        Ok(Self {
            height: u64::from_be_bytes(height.try_into().map_err(|_| InvalidUcaNumber)?),
            index: u32::from_be_bytes(index.try_into().map_err(|_| InvalidUcaNumber)?),
        })
    }
}

// 1 | two-digit index width | height | index. The reserved width 00
// escapes the original twelve-digit class namespace. No leading zero is
// required in the public number; the full u64 height and u32 index fit.
impl fmt::Display for UcaOriginV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let width = self.index.checked_ilog10().unwrap_or(0) + 1;
        let height_digits = self.height.checked_ilog10().unwrap_or(0) + 1;
        let prefix = if 3 + height_digits + width == 12 {
            "100"
        } else {
            "1"
        };
        write!(f, "{prefix}{width:02}{}{}", self.height, self.index)
    }
}

impl FromStr for UcaOriginV1 {
    type Err = InvalidUcaNumber;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if !(5..=33).contains(&text.len()) || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(InvalidUcaNumber);
        }
        let rest = text.strip_prefix('1').ok_or(InvalidUcaNumber)?;
        let rest = rest.strip_prefix("00").unwrap_or(rest);
        let width = rest
            .get(..2)
            .ok_or(InvalidUcaNumber)?
            .parse::<usize>()
            .map_err(|_| InvalidUcaNumber)?;
        let fields = &rest[2..];
        if !(1..=10).contains(&width) || fields.len() <= width {
            return Err(InvalidUcaNumber);
        }
        let (height, index) = fields.split_at(fields.len() - width);
        let value = Self {
            height: height.parse().map_err(|_| InvalidUcaNumber)?,
            index: index.parse().map_err(|_| InvalidUcaNumber)?,
        };
        if value.to_string() != text {
            return Err(InvalidUcaNumber);
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_number_is_canonical_disjoint_and_reversible() {
        let mut numbers = std::collections::BTreeSet::new();
        for height in [0, 1, 22, 999, 12_345_678, u64::MAX] {
            for index in [0, 1, 9, 10, 17, 100, u32::MAX] {
                let origin = UcaOriginV1 { height, index };
                let public = origin.to_string();
                assert_ne!(public.len(), 12);
                assert!(numbers.insert(public.clone()));
                assert_eq!(public.parse::<UcaOriginV1>().unwrap(), origin);
                assert_eq!(UcaOriginV1::from_bytes(&origin.to_bytes()).unwrap(), origin);
            }
        }
        assert_eq!(
            UcaOriginV1 {
                height: 22,
                index: 0
            }
            .to_string(),
            "101220"
        );
        assert_eq!(
            UcaOriginV1 {
                height: 22,
                index: 1
            }
            .to_string(),
            "101221"
        );
        assert_eq!(
            UcaOriginV1 {
                height: 22,
                index: 10
            }
            .to_string(),
            "1022210"
        );
        for invalid in [
            "",
            "100",
            "10000",
            "100001",
            "1012200x",
            "0101220",
            "1010220",
            "1022200",
            "10001220",
            "101123456780",
            "100000000000",
            "999999999999",
            "110224294967296",
            "101184467440737095516160",
        ] {
            assert!(invalid.parse::<UcaOriginV1>().is_err(), "{invalid}");
        }
    }
}
