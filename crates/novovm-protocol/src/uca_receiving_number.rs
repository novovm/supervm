//! Decimal reference to a UCA receiving authorization's issuance position.
//! Parsing identifies what to verify. A finalized authorization supplies the
//! concrete recipient account and key and determines whether it is current.
use crate::uca_number::{ProofPositionV2, UcaOriginV1};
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

/// Default receiving number from the two proofs in one enrollment transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UcaReceivingNumberV2(UcaOriginV1);

impl UcaReceivingNumberV2 {
    pub const fn for_enrollment(transaction: UcaOriginV1) -> Self {
        Self(transaction)
    }

    pub const fn identity(self) -> ProofPositionV2 {
        ProofPositionV2::identity(self.0)
    }

    pub const fn receiving(self) -> ProofPositionV2 {
        ProofPositionV2::receiving(self.0)
    }
}

impl fmt::Display for UcaReceivingNumberV2 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.identity(), self.receiving())
    }
}

impl FromStr for UcaReceivingNumberV2 {
    type Err = InvalidUcaReceivingNumber;
    fn from_str(number: &str) -> Result<Self, Self::Err> {
        if !(12..=68).contains(&number.len())
            || !number.len().is_multiple_of(2)
            || !number.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(InvalidUcaReceivingNumber);
        }
        let (identity, receiving) = number.split_at(number.len() / 2);
        let identity: ProofPositionV2 = identity.parse().map_err(|_| InvalidUcaReceivingNumber)?;
        let value = Self::for_enrollment(identity.transaction());
        if value.identity() != identity || value.receiving().to_string() != receiving {
            return Err(InvalidUcaReceivingNumber);
        }
        Ok(value)
    }
}

/// Private address of an additional asset account, issued after enrollment.
/// A parsed address still requires resolution against certified chain state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UcaAssetAccountNumberV1 {
    identity: ProofPositionV2,
    opening: ProofPositionV2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid canonical UCA asset account number")]
pub struct InvalidUcaAssetAccountNumber;

impl UcaAssetAccountNumberV1 {
    pub fn new(
        identity: ProofPositionV2,
        opening: ProofPositionV2,
    ) -> Result<Self, InvalidUcaAssetAccountNumber> {
        if identity.proof_index != ProofPositionV2::IDENTITY
            || opening.proof_index != ProofPositionV2::RECEIVING
            || opening.transaction() <= identity.transaction()
        {
            return Err(InvalidUcaAssetAccountNumber);
        }
        Ok(Self { identity, opening })
    }

    pub fn identity(self) -> ProofPositionV2 {
        self.identity
    }

    pub fn opening(self) -> ProofPositionV2 {
        self.opening
    }
}

// 4 | two-digit identity length | identity proof position | opening proof position.
impl fmt::Display for UcaAssetAccountNumberV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let identity = self.identity.to_string();
        write!(f, "4{:02}{identity}{}", identity.len(), self.opening)
    }
}

impl FromStr for UcaAssetAccountNumberV1 {
    type Err = InvalidUcaAssetAccountNumber;

    fn from_str(number: &str) -> Result<Self, Self::Err> {
        if !(15..=71).contains(&number.len()) || !number.bytes().all(|b| b.is_ascii_digit()) {
            return Err(InvalidUcaAssetAccountNumber);
        }
        let fields = number
            .strip_prefix('4')
            .ok_or(InvalidUcaAssetAccountNumber)?;
        let width: usize = fields[..2]
            .parse()
            .map_err(|_| InvalidUcaAssetAccountNumber)?;
        if !(6..=34).contains(&width) || fields.len() < 2 + width + 6 {
            return Err(InvalidUcaAssetAccountNumber);
        }
        let (identity, opening) = fields[2..].split_at(width);
        Self::new(
            identity.parse().map_err(|_| InvalidUcaAssetAccountNumber)?,
            opening.parse().map_err(|_| InvalidUcaAssetAccountNumber)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn additional_assets_use_a_separate_canonical_namespace() {
        let origin = UcaOriginV1 {
            height: 1,
            index: 0,
        };
        let identity = ProofPositionV2::identity(origin);
        let default = UcaReceivingNumberV2::for_enrollment(origin);
        assert_eq!(default.to_string(), "301100301101");
        assert!(UcaAssetAccountNumberV1::new(identity, default.receiving()).is_err());
        assert!(default
            .to_string()
            .parse::<UcaAssetAccountNumberV1>()
            .is_err());

        for (height, index) in [(1, 1), (100, 5), (100, 8), (u64::MAX, u32::MAX)] {
            let issuance = UcaOriginV1 { height, index };
            let opening = ProofPositionV2::receiving(issuance);
            let account = UcaAssetAccountNumberV1::new(identity, opening).unwrap();
            let encoded = account.to_string();
            assert_eq!(encoded.parse(), Ok(account));
            assert_eq!(account.identity(), identity);
            assert_eq!(account.opening(), opening);
            assert!(encoded.parse::<UcaReceivingNumberV2>().is_err());
            assert!(encoded.parse::<UcaReceivingNumberV1>().is_err());
            assert!(
                UcaAssetAccountNumberV1::new(identity, ProofPositionV2::identity(issuance))
                    .is_err()
            );
        }
    }

    #[test]
    fn v2_receiving_numbers_require_two_ordered_proofs_of_one_transaction() {
        for height in [1, 92, 10_001, u64::MAX] {
            for index in [0, 1, 9, 10, u32::MAX] {
                let row = UcaOriginV1 { height, index };
                let number = UcaReceivingNumberV2::for_enrollment(row);
                assert_eq!(number.to_string().parse(), Ok(number));
                assert_eq!(
                    number.identity().transaction(),
                    number.receiving().transaction()
                );
                assert_eq!(
                    ProofPositionV2::from_bytes(&number.receiving().to_bytes()),
                    Ok(number.receiving())
                );
                assert_eq!(
                    crate::uca_number::parse_identity_number(&number.identity().to_string()),
                    Ok(row)
                );
                assert!(
                    crate::uca_number::parse_identity_number(&number.receiving().to_string())
                        .is_err()
                );
                let different = ProofPositionV2::receiving(UcaOriginV1 {
                    height,
                    index: index ^ 1,
                });
                assert!(format!("{}{different}", number.identity())
                    .parse::<UcaReceivingNumberV2>()
                    .is_err());
                assert!(format!("{}{}", number.receiving(), number.identity())
                    .parse::<UcaReceivingNumberV2>()
                    .is_err());
            }
        }
    }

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
