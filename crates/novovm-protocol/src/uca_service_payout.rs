//! A service's single active payout setting, independent of wallet account issuance.
use crate::{
    native_query::AccountId, uca_number::UcaOriginV1, uca_receiving_number::UcaReceivingNumberV1,
};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ServicePayoutRoleV1 {
    Node = 0,
    Merchant = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServicePayoutOwnerV1 {
    pub uca_number: UcaOriginV1,
    pub role: ServicePayoutRoleV1,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServicePayoutBindingV1 {
    number: UcaReceivingNumberV1,
    account: AccountId,
    revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ServicePayoutError {
    #[error("invalid service payout chain domain")]
    ChainDomain,
    #[error("invalid service payout account")]
    Account,
    #[error("service payout binding revision conflicts with the current state")]
    Revision,
}

impl ServicePayoutOwnerV1 {
    /// The service state uses exactly one slot per UCA and role on a chain.
    /// Transport coordinates and the selected payment number can both change.
    pub fn slot(self, chain_id: u64, genesis: &[u8; 32]) -> Result<[u8; 32], ServicePayoutError> {
        if chain_id == 0 || *genesis == [0; 32] {
            return Err(ServicePayoutError::ChainDomain);
        }
        let mut digest = Sha256::new();
        digest.update(b"NOVOVM/UCA/service-payout-slot/v1\0");
        digest.update(chain_id.to_be_bytes());
        digest.update(genesis);
        digest.update(self.uca_number.to_bytes());
        digest.update([self.role as u8]);
        Ok(digest.finalize().into())
    }
}

impl ServicePayoutBindingV1 {
    /// Apply a setting change against the current value of the owner's slot.
    /// The caller authenticates the owner and resolves the number from the
    /// certified receipt before using this transition.
    pub fn assign(
        current: Option<&Self>,
        expected_revision: u64,
        number: UcaReceivingNumberV1,
        account: AccountId,
    ) -> Result<Self, ServicePayoutError> {
        if account.as_bytes().iter().all(|&byte| byte == 0) {
            return Err(ServicePayoutError::Account);
        }
        if let Some(current) = current {
            if current.number == number
                && current.account == account
                && (expected_revision == current.revision
                    || expected_revision.checked_add(1) == Some(current.revision))
            {
                return Ok(current.clone());
            }
        }
        if expected_revision != current.map_or(0, |binding| binding.revision) {
            return Err(ServicePayoutError::Revision);
        }
        let revision = expected_revision
            .checked_add(1)
            .ok_or(ServicePayoutError::Revision)?;
        Ok(Self {
            number,
            account,
            revision,
        })
    }

    pub fn number(&self) -> UcaReceivingNumberV1 {
        self.number
    }

    pub fn account(&self) -> &AccountId {
        &self.account
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_slot_per_service_and_independent_roles() {
        let node = ServicePayoutOwnerV1 {
            uca_number: UcaOriginV1 {
                height: 9,
                index: 1,
            },
            role: ServicePayoutRoleV1::Node,
        };
        let merchant = ServicePayoutOwnerV1 {
            role: ServicePayoutRoleV1::Merchant,
            ..node
        };
        assert_ne!(node.slot(1, &[1; 32]), merchant.slot(1, &[1; 32]));
        assert_ne!(node.slot(1, &[1; 32]), node.slot(1, &[2; 32]));
        assert!(node.slot(0, &[1; 32]).is_err());
    }

    #[test]
    fn rebinding_updates_one_setting_and_keeps_known_task_destination() {
        let owner = UcaOriginV1 {
            height: 9,
            index: 1,
        };
        let number =
            |index| UcaReceivingNumberV1::new(owner, UcaOriginV1 { height: 10, index }).unwrap();
        let first = ServicePayoutBindingV1::assign(None, 0, number(1), AccountId::Bytes32([1; 32]))
            .unwrap();
        let task_account = first.account().clone();
        let second =
            ServicePayoutBindingV1::assign(Some(&first), 1, number(2), AccountId::Bytes32([2; 32]))
                .unwrap();
        let stale = ServicePayoutBindingV1::assign(
            Some(&second),
            1,
            number(1),
            AccountId::Bytes32([1; 32]),
        );
        assert_eq!(stale, Err(ServicePayoutError::Revision));
        let retry = ServicePayoutBindingV1::assign(
            Some(&second),
            1,
            number(2),
            AccountId::Bytes32([2; 32]),
        )
        .unwrap();
        assert_eq!(second, retry);
        assert_eq!(second.number(), number(2));
        assert_eq!(second.revision(), 2);
        assert_eq!(task_account, AccountId::Bytes32([1; 32]));
    }
}
