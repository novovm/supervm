//! Reserve a reward rank at authenticated identity execution. No note, fee,
//! controller or supply entry is written until the recovery proofs settle.
use super::*;
use crate::native_pipeline::business::{
    nov_privacy::note_state::{private_allocations::view_authority, private_economy},
    quoted_transfer::Account as TreasuryAccount,
    uca_spend_state::{account_read_declarations, read_account_authority_with},
};
use novovm_protocol::{
    native_economics::{enrollment_amounts, EnrollmentFeeSource as Funding, FOUNDER_UCA_ORIGIN},
    nov_network::{CHAIN_ID, GENESIS},
    private_nov::private_nov_owner_reference,
    uca_spend::NATIVE_NOV_ASSET as NOV,
};

// Domain::economic_domain from verified H0 issuance.json (SHA-256
// feb67b5b2dff82a1d1a673af13725fd617a1e8df9e642ccdd56e01483b6beb8e).
// Used for planning only. Execute reconstructs it from authenticated state.
pub(super) const PIN: NodeHash = [
    0x78, 0xa0, 0xaf, 0x5c, 0xa0, 0x68, 0x70, 0x0e, 0x8e, 0xfc, 0xc4, 0xeb, 0xa5, 0xef, 0xb2, 0xd0,
    0x36, 0x6a, 0x98, 0x01, 0xe0, 0xe3, 0x6e, 0x7d, 0x7b, 0x40, 0x22, 0x1e, 0xe4, 0x08, 0x9f, 0x19,
];
const PREFIX: &[u8] = b"novovm/private-economy/v1/deferred/";

pub(super) fn counter() -> Vec<u8> {
    [PREFIX, &PIN[..], b"/count"].concat()
}

pub(super) fn ticket(origin: UcaOriginV1) -> Vec<u8> {
    [PREFIX, &PIN[..], b"/origin/", &origin.to_bytes()[..]].concat()
}

fn check(
    context: &BatchContext,
    binding: &EnrollmentAccountIntent,
    origin: UcaOriginV1,
) -> Result<()> {
    ensure!(
        (context.chain_id, context.genesis_config_commitment) == (CHAIN_ID, GENESIS)
            && (binding.chain_id, binding.genesis) == (CHAIN_ID, GENESIS)
            && binding.founder_asset_account.is_none()
            && origin.height == context.height
            && origin.height >= 2
            && context.parent_height.checked_add(1) == Some(origin.height),
        "invalid deferred enrollment domain or position"
    );
    Ok(())
}

pub(crate) fn deferred_access(
    context: &BatchContext,
    signed: &SignedEconomicEnrollmentV1,
    binding: &EnrollmentAccountIntent,
    origin: UcaOriginV1,
) -> Result<Vec<DeclaredAccess>> {
    check(context, binding, origin)?;
    ensure!(
        signed.sponsor.is_none() && signed.founder_asset_account.is_none(),
        "ordinary enrollment required"
    );
    binding.check_asset_roles(signed.treasury_account, None)?;
    let account = TreasuryAccount::try_from(signed.treasury_account.as_bytes())
        .map_err(anyhow::Error::msg)?;
    let mut access = account_read_declarations(CHAIN_ID, &GENESIS, &account)?;
    access.extend(credential_access(binding, origin, true)?);
    // BatchPlan already requires absence of the retired ledger.
    let [supply, cursor, _] = private_economy::supply_keys(PIN)?;
    for key in [
        supply,
        cursor,
        receiving_prefix(CHAIN_ID, &GENESIS, FOUNDER_UCA_ORIGIN),
        view_authority::view_key(PIN, &signed.treasury_account),
    ] {
        access.push(DeclaredAccess {
            key,
            may_put: false,
            may_delete: false,
        });
    }
    for key in [ticket(origin), counter()] {
        access.push(DeclaredAccess {
            key,
            may_put: true,
            may_delete: false,
        });
    }
    Ok(access)
}

fn reserve(settled: u64, previous: Option<&[u8]>) -> Result<(u64, u64)> {
    let rank = match previous {
        None => settled,
        Some(bytes) => u64::from_be_bytes(bytes.try_into()?),
    };
    ensure!(rank >= settled, "reward reservation behind supply");
    let amounts = enrollment_amounts(rank, Funding::Reward)?;
    ensure!(
        amounts.sponsor_debit_atoms == 0
            && amounts.recipient_atoms.checked_add(amounts.treasury_atoms)
                == Some(amounts.total_issuance_atoms)
            && rank.checked_add(1) == Some(amounts.next_nonfounder_count),
        "invalid reservation"
    );
    Ok((rank, amounts.next_nonfounder_count))
}

impl PaidEnrollment {
    pub(in crate::native_pipeline::business::uca_registration) fn stage_deferred(
        &self,
        context: &BatchContext,
        origin: UcaOriginV1,
        request_hash: NodeHash,
        intent_digest: NodeHash,
        mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<(Vec<StateChange>, StateChange)> {
        check(context, &self.binding, origin)?;
        ensure!(
            self.sponsor.is_none()
                && self.verified_deliveries.is_none()
                && request_hash != [0; 32]
                && intent_digest != [0; 32]
                && intent_digest == self.binding.enrollment_intent_digest,
            "unexpected deferred authorization"
        );
        self.binding.check_asset_roles(self.treasury, None)?;
        let bytes = read(&receiving_prefix(CHAIN_ID, &GENESIS, FOUNDER_UCA_ORIGIN))?
            .ok_or_else(|| anyhow::anyhow!("missing H1 credential"))?;
        let founder: ReceivingRecord = postcard::from_bytes(&bytes)?;
        let domain = private_economy::Domain {
            chain: CHAIN_ID,
            signing_domain: GENESIS,
            founder_binding: private_nov_owner_reference(&founder.account),
            treasury_binding: private_nov_owner_reference(&self.treasury),
        };
        ensure!(
            matches!(founder.account, AccountId::Bytes32(_))
                && founder.account != self.binding.receiving_account()?
                && postcard::to_allocvec(&founder)? == bytes
                && domain.economic_domain()? == PIN,
            "untrusted founder or treasury"
        );
        let account =
            TreasuryAccount::try_from(self.treasury.as_bytes()).map_err(anyhow::Error::msg)?;
        let current = read_account_authority_with(CHAIN_ID, &GENESIS, &account, &mut read)?;
        let record = read(&view_authority::view_key(PIN, &self.treasury))?
            .ok_or_else(|| anyhow::anyhow!("missing treasury view"))?;
        let (epoch, _, _) = view_authority::decode_record(&record)?;
        ensure!(
            current.active && current.asset == NOV && current.current_spend_epoch == epoch,
            "invalid treasury authority"
        );
        let (settled, ..) = private_economy::verified_supply(PIN, &mut read)?;
        let key = counter();
        let (rank, next) = reserve(settled, read(&key)?.as_deref())?;
        let mut writes = self.credential_changes(origin, request_hash)?;
        // Origin is in the key. The receipt binds both the submitted bytes
        // and canonical intent, never a caller-supplied rank or amount.
        writes.push(StateChange::Put {
            key: ticket(origin),
            value: postcard::to_allocvec(&(
                rank,
                request_hash,
                intent_digest,
                self.binding.receiving_key_ref,
            ))?,
        });
        for change in &writes {
            let StateChange::Put { key, .. } = change else {
                anyhow::bail!("unexpected deletion")
            };
            ensure!(
                read(key)?.is_none(),
                "occupied receiving credential or reward reservation"
            );
        }
        Ok((
            writes,
            StateChange::Put {
                key,
                value: next.to_be_bytes().to_vec(),
            },
        ))
    }
}

#[test]
fn deferred_reservations_use_actual_batch_order() -> Result<()> {
    let (first, next) = reserve(99, None)?;
    assert_eq!((first, next), (99, 100));
    assert_eq!(reserve(99, Some(&next.to_be_bytes()))?, (100, 101));
    assert_ne!(
        ticket(UcaOriginV1 {
            height: 4,
            index: 0
        }),
        ticket(UcaOriginV1 {
            height: 4,
            index: 1
        })
    );
    assert!(reserve(100, Some(&99u64.to_be_bytes())).is_err());
    assert!(reserve(99, Some(&[0; 7])).is_err());
    assert!(reserve(10_000, None).is_err());
    Ok(())
}
