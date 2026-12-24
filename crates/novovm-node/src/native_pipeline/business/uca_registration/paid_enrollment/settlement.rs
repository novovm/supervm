//! V16 settlements consume authenticated reservations, never register a second identity.
use super::deferred_reward::{counter, ticket, PIN};
use super::reward_capture::reward_access;
use super::*;
use crate::native_pipeline::business::nov_privacy::note_state::private_economy;
use novovm_protocol::native_economics::reward::packet::{self, Packet};
use std::collections::BTreeSet;

pub(crate) fn ticket_key(origin: UcaOriginV1) -> Vec<u8> {
    ticket(origin)
}
/// Only a certified state reader may supply this lookup. The caller must
/// independently verify origin and the original signatures.
pub(crate) fn reserved_rank(
    reviewed: &[u8],
    position: UcaOriginV1,
    mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
) -> Result<(NodeHash, u64)> {
    use novovm_protocol::nov_network::{CHAIN_ID, GENESIS};
    let signed = SignedEconomicEnrollmentV1::decode(reviewed)?;
    let (_, binding) = signed.check_shape()?;
    ensure!(
        binding.chain_id == CHAIN_ID
            && binding.genesis == GENESIS
            && signed.sponsor.is_none()
            && signed.founder_asset_account.is_none(),
        "invalid reward request"
    );
    let bytes = read(&ticket(position))?
        .ok_or_else(|| anyhow::anyhow!("no finalized reward reservation"))?;
    ensure!(bytes.len() != 32, "reward already settled");
    let fields: (u64, NodeHash, NodeHash, NodeHash) = postcard::from_bytes(&bytes)?;
    ensure!(
        postcard::to_allocvec(&fields)? == bytes
            && fields.1 == NodeHash::from(Sha256::digest(reviewed))
            && fields.2 == binding.enrollment_intent_digest
            && fields.3 == binding.receiving_key_ref,
        "reservation does not match request"
    );
    let (credential, public) = read_issued_credential(
        CHAIN_ID,
        &GENESIS,
        ProofPositionV2::receiving(position),
        &mut read,
    )?;
    ensure!(
        credential.enrollment_hash == fields.1
            && credential.account == binding.receiving_account()?
            && public == signed.receiving_public_key,
        "wrong enrollment recipient"
    );
    let total = u64::from_be_bytes(
        read(&counter())?
            .ok_or_else(|| anyhow::anyhow!("missing reservation count"))?
            .as_slice()
            .try_into()?,
    );
    private_economy::RewardSupply::capture(PIN, read)?.settle(fields.0, total)?;
    Ok((PIN, fields.0))
}

pub(crate) fn verify_reserved(
    owner: &AoemExecFacade,
    raw: &[u8],
    reviewed: &[u8],
    parent: NodeHash,
    position: UcaOriginV1,
    mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
) -> Result<()> {
    let (pin, rank) = reserved_rank(reviewed, position, &mut read)?;
    let p = packet::decode(raw)?;
    let c = &p.context;
    ensure!(
        raw.starts_with(b"NUIR\x08\x41")
            && (c.chain, c.genesis)
                == (
                    novovm_protocol::nov_network::CHAIN_ID,
                    novovm_protocol::nov_network::GENESIS
                )
            && p.request == reviewed
            && c.parent == parent
            && c.position == position
            && p.economic_pin == pin
            && c.prior_count == rank,
        "stale reward or different reservation"
    );
    let signed = SignedEconomicEnrollmentV1::decode(reviewed)?;
    let (_, binding) = signed.check_shape()?;
    let proof = owner.verify_paid_first_enrollment(&signed, c.chain, c.genesis, position.height)?;
    let payment = PaidEnrollment::verify(owner, signed, &proof, binding)?;
    payment.check_reward_signatures(owner, &p)?;
    payment.authenticate_treasury(c.chain, c.genesis, &p, read)?;
    PaidEnrollment::verify_reward_proofs(owner, &p, &p.recovery_instances(rank)?)
}

pub(crate) struct Settlement {
    payment: PaidEnrollment,
    raw_hash: NodeHash,
}

pub(crate) fn decode_settlement<'a>(ctx: &BatchContext, raw: &'a [u8]) -> Result<Packet<'a>> {
    ensure!(
        supports_deferred_enrollment(ctx) && raw.starts_with(b"NUIR\x08\x41"),
        "inactive settlement"
    );
    let p = packet::decode(raw)?;
    let c = &p.context;
    ensure!(
        p.economic_pin == PIN
            && c.chain == ctx.chain_id
            && c.genesis == ctx.genesis_config_commitment
            && c.parent == ctx.parent_state_root
            && c.position.height <= ctx.parent_height
            && ctx.parent_height.checked_add(1) == Some(ctx.height)
            && p.recovery_proofs.is_some(),
        "settlement requires prior finalized enrollment and current parent"
    );
    Ok(p)
}

fn receipt(raw: &[u8], p: &Packet<'_>) -> Vec<u8> {
    [
        b"NVRSET01".as_slice(),
        &p.context.position.to_bytes(),
        &Sha256::digest(p.request)[..],
        &Sha256::digest(raw)[..],
    ]
    .concat()
}

pub(crate) fn settlement_archive(
    ctx: &BatchContext,
    raws: &[Vec<u8>],
    receipts: &[Vec<u8>],
) -> Result<Vec<DeclaredAccess>> {
    ensure!(
        !raws.is_empty() && raws.len() == receipts.len(),
        "incomplete settlement archive"
    );
    let mut access = Vec::new();
    for (raw, actual) in raws.iter().zip(receipts) {
        let p = decode_settlement(ctx, raw)?;
        ensure!(*actual == receipt(raw, &p), "settlement receipt mismatch");
        let signed = SignedEconomicEnrollmentV1::decode(p.request)?;
        let (_, binding) = signed.check_shape()?;
        access.extend(declarations_for(&p, &binding)?);
    }
    merge_access(&mut access);
    Ok(access)
}

fn declarations_for(
    p: &Packet<'_>,
    binding: &EnrollmentAccountIntent,
) -> Result<Vec<DeclaredAccess>> {
    let mut access = reward_access(p)?;
    access.extend(credential_access(binding, p.context.position, false)?);
    access.push(DeclaredAccess {
        key: private_economy::supply_keys(PIN)?[0].clone(),
        may_put: true,
        may_delete: false,
    });
    access.push(DeclaredAccess {
        key: counter(),
        may_put: false,
        may_delete: false,
    });
    access.push(DeclaredAccess {
        key: ticket(p.context.position),
        may_put: true,
        may_delete: false,
    });
    for change in private_economy::settlement_effects(
        p,
        binding.enrollment_intent_digest,
        binding.receiving_key_ref,
    )? {
        let StateChange::Put { key, .. } = change else {
            anyhow::bail!("unexpected reward erasure")
        };
        access.push(DeclaredAccess {
            key,
            may_put: true,
            may_delete: false,
        });
    }
    Ok(access)
}

impl Settlement {
    pub(crate) fn prepare(
        ctx: &BatchContext,
        owner: &AoemExecFacade,
        raw: &[u8],
    ) -> Result<(Self, Vec<DeclaredAccess>)> {
        let p = decode_settlement(ctx, raw)?;
        let signed = SignedEconomicEnrollmentV1::decode(p.request)?;
        let (_, binding) = signed.check_shape()?;
        let proof = owner.verify_paid_first_enrollment(
            &signed,
            ctx.chain_id,
            ctx.genesis_config_commitment,
            p.context.position.height,
        )?;
        let mut payment = PaidEnrollment::verify(owner, signed, &proof, binding)?;
        payment.check_reward_signatures(owner, &p)?;
        let instances = p.recovery_instances(p.context.prior_count)?;
        PaidEnrollment::verify_reward_proofs(owner, &p, &instances)?;
        payment.verified_deliveries = Some(Box::new(instances));
        let access = declarations_for(&p, &payment.binding)?;
        Ok((
            Self {
                payment,
                raw_hash: Sha256::digest(raw).into(),
            },
            access,
        ))
    }

    pub(crate) fn execute(rows: Vec<Self>, input: OwnedBatchInput) -> Result<ExecutedRegistration> {
        let ctx = input.plan().context();
        ensure!(
            !rows.is_empty()
                && rows.len() == input.plan().transaction_count()
                && ctx.parent_state_root == input.state_input().parent_root(),
            "wrong settlement capture"
        );
        let supply_key = private_economy::supply_keys(PIN)?[0].clone();
        let mut supply = private_economy::RewardSupply::capture(PIN, |key| input.read(key))?;
        let reserved = u64::from_be_bytes(
            input
                .read(&counter())?
                .ok_or_else(|| anyhow::anyhow!("missing reward cursor"))?
                .as_slice()
                .try_into()?,
        );
        let mut writes = Vec::new();
        let mut receipts = Vec::with_capacity(rows.len());
        let mut keys = BTreeSet::new();
        for (i, row) in rows.into_iter().enumerate() {
            let raw = input.plan().canonical_transaction(i)?;
            ensure!(
                row.raw_hash == NodeHash::from(Sha256::digest(&raw)),
                "changed settlement bytes"
            );
            let p = decode_settlement(ctx, &raw)?;
            let position = p.context.position;
            let request = NodeHash::from(Sha256::digest(p.request));
            let payment = row.payment;
            let binding = payment.binding;
            let key = ticket(position);
            let expected = postcard::to_allocvec(&(
                p.context.prior_count,
                request,
                binding.enrollment_intent_digest,
                binding.receiving_key_ref,
            ))?;
            ensure!(
                p.context.prior_count < reserved
                    && keys.insert(key.clone())
                    && input.read(&key)?.as_deref() == Some(expected.as_slice()),
                "missing, replaced or spent reward entitlement"
            );
            let (record, public) = read_issued_credential(
                ctx.chain_id,
                &ctx.genesis_config_commitment,
                ProofPositionV2::receiving(position),
                |k| input.read(k),
            )?;
            ensure!(
                record.enrollment_hash == request
                    && record.account == binding.receiving_account()?
                    && public == payment.receiving_public_key,
                "wrong issued recipient"
            );
            payment.authenticate_treasury(
                ctx.chain_id,
                ctx.genesis_config_commitment,
                &p,
                |k| input.read(k),
            )?;
            supply.settle(p.context.prior_count, reserved)?;
            let instances = p.recovery_instances(p.context.prior_count)?;
            ensure!(
                payment.verified_deliveries.as_deref() == Some(&instances),
                "changed reward delivery"
            );
            writes.push(StateChange::Put {
                key,
                value: row.raw_hash.to_vec(),
            });
            for change in private_economy::settlement_effects(
                &p,
                binding.enrollment_intent_digest,
                binding.receiving_key_ref,
            )? {
                let StateChange::Put { key, value } = change else {
                    anyhow::bail!("unexpected settlement erasure")
                };
                ensure!(
                    keys.insert(key.clone()) && input.read(&key)?.is_none(),
                    "duplicate settlement output or authority"
                );
                writes.push(StateChange::Put { key, value });
            }
            receipts.push(receipt(&raw, &p));
        }
        writes.push(StateChange::Put {
            key: supply_key,
            value: supply.encode(),
        });
        Ok(ExecutedRegistration {
            effects: input.stage(&writes)?,
            receipts,
        })
    }
}
