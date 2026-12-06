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

/// One logical proof inside a finalized transaction. The transaction index
/// always identifies an actual row in the certified block body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProofPositionV2 {
    pub block_height: u64,
    pub transaction_index: u32,
    pub proof_index: u8,
}

impl ProofPositionV2 {
    pub const IDENTITY: u8 = 0;
    pub const RECEIVING: u8 = 1;

    pub const fn identity(transaction: UcaOriginV1) -> Self {
        Self::at(transaction, Self::IDENTITY)
    }

    pub const fn receiving(transaction: UcaOriginV1) -> Self {
        Self::at(transaction, Self::RECEIVING)
    }

    const fn at(transaction: UcaOriginV1, proof_index: u8) -> Self {
        Self {
            block_height: transaction.height,
            transaction_index: transaction.index,
            proof_index,
        }
    }

    pub const fn transaction(self) -> UcaOriginV1 {
        UcaOriginV1 {
            height: self.block_height,
            index: self.transaction_index,
        }
    }

    pub fn to_bytes(self) -> [u8; 13] {
        let mut bytes = [0; 13];
        bytes[..12].copy_from_slice(&self.transaction().to_bytes());
        bytes[12] = self.proof_index;
        bytes
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, InvalidUcaNumber> {
        let bytes: &[u8; 13] = bytes.try_into().map_err(|_| InvalidUcaNumber)?;
        let origin = UcaOriginV1::from_bytes(&bytes[..12])?;
        match bytes[12] {
            Self::IDENTITY => Ok(Self::identity(origin)),
            Self::RECEIVING => Ok(Self::receiving(origin)),
            _ => Err(InvalidUcaNumber),
        }
    }
}

// 3 | two-digit transaction-index width | height | transaction index | proof index.
// The leading namespace is disjoint from legacy UCA and receiving numbers.
impl fmt::Display for ProofPositionV2 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let width = self.transaction_index.checked_ilog10().unwrap_or(0) + 1;
        write!(
            f,
            "3{width:02}{}{}{}",
            self.block_height, self.transaction_index, self.proof_index
        )
    }
}

impl FromStr for ProofPositionV2 {
    type Err = InvalidUcaNumber;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if !(6..=34).contains(&text.len()) || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(InvalidUcaNumber);
        }
        let digits = text.strip_prefix('3').ok_or(InvalidUcaNumber)?;
        let width = digits[..2].parse::<usize>().map_err(|_| InvalidUcaNumber)?;
        let body = &digits[2..digits.len() - 1];
        if !(1..=10).contains(&width) || body.len() <= width {
            return Err(InvalidUcaNumber);
        }
        let (height, transaction) = body.split_at(body.len() - width);
        let origin = UcaOriginV1 {
            height: height.parse().map_err(|_| InvalidUcaNumber)?,
            index: transaction.parse().map_err(|_| InvalidUcaNumber)?,
        };
        let position = Self::at(origin, digits.as_bytes()[digits.len() - 1] - b'0');
        if !matches!(position.proof_index, Self::IDENTITY | Self::RECEIVING)
            || position.to_string() != text
        {
            return Err(InvalidUcaNumber);
        }
        Ok(position)
    }
}

/// Compatibility decoding is used only where a chain can serve both number formats.
pub fn parse_identity_number(number: &str) -> Result<UcaOriginV1, InvalidUcaNumber> {
    if number.starts_with('3') {
        let position = number.parse::<ProofPositionV2>()?;
        if position.proof_index != ProofPositionV2::IDENTITY {
            return Err(InvalidUcaNumber);
        }
        return Ok(position.transaction());
    }
    number.parse()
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
