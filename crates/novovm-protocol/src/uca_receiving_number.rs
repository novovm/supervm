//! Decimal reference to a UCA receiving authorization's issuance position.
//! Parsing identifies what to verify. A finalized authorization supplies the
//! concrete recipient account and key and determines whether it is current.
use crate::uca_number::UcaOriginV1;
use std::{fmt, str::FromStr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UcaReceivingNumberV1 {
    owner: UcaOriginV1,
    issuance: UcaOriginV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid canonical UCA receiving number")]
pub struct InvalidUcaReceivingNumber;

impl UcaReceivingNumberV1 {
    pub fn new(
        owner: UcaOriginV1,
        issuance: UcaOriginV1,
    ) -> Result<Self, InvalidUcaReceivingNumber> {
        if issuance.height == 0 || issuance <= owner {
            return Err(InvalidUcaReceivingNumber);
        }
        Ok(Self { owner, issuance })
    }

    pub fn owner(self) -> UcaOriginV1 {
        self.owner
    }

    pub fn issuance(self) -> UcaOriginV1 {
        self.issuance
    }
}

// 2 | two-digit UCA number length | canonical UCA number | issuance position.
// Both position numbers retain the existing UCA height/index encoding. A
// batched command that issues multiple credentials must provide unique
// consensus positions before these references can be assigned.
impl fmt::Display for UcaReceivingNumberV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let owner = self.owner.to_string();
        write!(f, "2{:02}{owner}{}", owner.len(), self.issuance)
    }
}

impl FromStr for UcaReceivingNumberV1 {
    type Err = InvalidUcaReceivingNumber;

    fn from_str(number: &str) -> Result<Self, Self::Err> {
        if !(13..=69).contains(&number.len()) || !number.bytes().all(|b| b.is_ascii_digit()) {
            return Err(InvalidUcaReceivingNumber);
        }
        let fields = number.strip_prefix('2').ok_or(InvalidUcaReceivingNumber)?;
        let width: usize = fields[..2].parse().map_err(|_| InvalidUcaReceivingNumber)?;
        if !(5..=33).contains(&width) || fields.len() < 2 + width + 5 {
            return Err(InvalidUcaReceivingNumber);
        }
        let (owner, issuance) = fields[2..].split_at(width);
        Self::new(
            owner.parse().map_err(|_| InvalidUcaReceivingNumber)?,
            issuance.parse().map_err(|_| InvalidUcaReceivingNumber)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiving_numbers_round_trip_and_distinguish_same_block_issuance() {
        let number = |owner, height, index| {
            UcaReceivingNumberV1::new(owner, UcaOriginV1 { height, index }).unwrap()
        };
        let owner = UcaOriginV1 {
            height: 8,
            index: 0,
        };
        let first = number(owner, 8, 1);
        let second = number(owner, 8, 2);
        assert_ne!(first.to_string(), second.to_string());
        assert_ne!(first.to_string(), owner.to_string());
        assert_eq!(first.to_string().parse(), Ok(first));
        assert_eq!(second.to_string().parse(), Ok(second));
        let max = number(
            UcaOriginV1 {
                height: u64::MAX,
                index: u32::MAX - 1,
            },
            u64::MAX,
            u32::MAX,
        );
        assert_eq!(max.to_string().parse(), Ok(max));
    }

    #[test]
    fn receiving_number_rejects_invalid_namespace_and_issuance_order() {
        let owner = UcaOriginV1 {
            height: 5,
            index: 1,
        };
        assert!(UcaReceivingNumberV1::new(owner, owner).is_err());
        assert!(UcaReceivingNumberV1::new(
            owner,
            UcaOriginV1 {
                height: 4,
                index: 0
            }
        )
        .is_err());
        assert!(UcaReceivingNumberV1::new(
            UcaOriginV1 {
                height: 0,
                index: 0
            },
            UcaOriginV1 {
                height: 0,
                index: 1
            },
        )
        .is_err());
        for input in ["101510", "2051015110150", "2051015110152x", "3061015110152"] {
            assert!(input.parse::<UcaReceivingNumberV1>().is_err(), "{input}");
        }
    }
}
