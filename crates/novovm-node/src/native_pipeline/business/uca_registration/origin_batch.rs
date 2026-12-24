//! One captured parent and ordered receipts for a batch of registration origins.
use super::paid_enrollment::{self, PaidEnrollment};
use super::*;
use crate::native_pipeline::business::nov_privacy::note_state::private_economy::{
    founder as h1, Domain,
};
use crate::native_pipeline::business::{
    uca_application::{phone_recovery, ApplicationGrantAccessV1},
    uca_identity::IdentityAccessV1,
    uca_number::{identity_number_key, identity_origin_key, origin_identity_key},
    uca_registration_origin::{verify_origin_claim, RegistrationOriginTrust, VerifiedOriginClaim},
};
use crate::native_pipeline::service::config::uca_genesis::GenesisFounderAuthorityV1;
use anyhow::Context;
use novovm_exec::uca_enrollment::VerifiedUcaFirstEnrollmentV1;
use novovm_protocol::native_economics::FOUNDER_UCA_ORIGIN;
use novovm_protocol::private_nov::private_nov_owner_reference;
use novovm_protocol::uca_enrollment::{
    is_first_enrollment, SignedUcaFirstEnrollmentV1, UcaFirstEnrollmentIntentV1,
};
use novovm_protocol::{
    native_economics::{
        reward::packet::{self as reward_packet, is_economic_wire as is_economic_enrollment},
        EnrollmentAccountIntent, SignedEconomicEnrollmentV1,
    },
    native_query::{AccountId, IdentityStatusV1},
    uca_application::{ApplicationGrantSelectorV1, APPLICATION_GRANT_NO_EXPIRY},
    uca_number::{ProofPositionV2, UcaOriginV1},
};
use std::collections::BTreeSet;

/// 33 original identity pages, one old-number guard and two origin keys.
pub(crate) const ORIGIN_REGISTRATION_ROW_KEYS: usize = 36;
pub(crate) const FIRST_ENROLLMENT_ROW_KEYS: usize = ORIGIN_REGISTRATION_ROW_KEYS + 2;
// V14 also captures the second grant, phone recovery index, H0 pin,
// private supply and the two replay markers. Include the phone key in RPC budgets.
pub(crate) const FOUNDER_ENROLLMENT_ROW_KEYS: usize =
    FIRST_ENROLLMENT_ROW_KEYS + 2 + 1 + 4 + paid_enrollment::RECEIVING_KEYS;
pub(crate) const ECONOMIC_ENROLLMENT_ROW_KEYS: usize = FIRST_ENROLLMENT_ROW_KEYS + 4;

pub(crate) struct OriginPlan {
    plan: BatchPlan,
    rows: OriginRows,
}
pub(crate) struct OriginRows(
    Vec<AuthorizedRow>,
    Vec<paid_enrollment::settlement::Settlement>,
);
struct AuthorizedRow {
    proof: RegistrationProof,
    origin: UcaOriginV1,
    claim: Option<VerifiedOriginClaim>,
}

enum RegistrationProof {
    Legacy(VerifiedUcaRegistrationV1),
    FirstEnrollment {
        proof: VerifiedUcaFirstEnrollmentV1,
        request_hash: NodeHash,
        paid: Option<PaidEnrollment>,
    },
}
pub(crate) struct OriginInput {
    input: OwnedBatchInput,
    rows: OriginRows,
}

// Only this module can attest that origin and reward proof checks ran.
pub(crate) struct ReviewedOrigin(());

impl OriginPlan {
    pub(crate) fn prepare(
        raws: Vec<Vec<u8>>,
        context: BatchContext,
        policy: &super::super::direct_nov_fee::DirectNovFeePolicy,
        budget: PlanBudget,
        owner: &AoemExecFacade,
        trust: Option<&RegistrationOriginTrust>,
    ) -> Result<Self> {
        ensure!(
            supports_origin_registration(&context) && matches_profile(&context, policy)?,
            "origin registration business contract mismatch"
        );
        let atomic = supports_first_enrollment(&context);
        let founder = supports_founder_enrollment(&context);
        let paid = supports_paid_enrollment(&context);
        let row_keys = if founder {
            ensure!(
                context.height == 1
                    && raws.len() == 1
                    && raws.first().is_some_and(|raw| is_economic_enrollment(raw)),
                "founder initialization requires exactly one signed first enrollment at height one"
            );
            FOUNDER_ENROLLMENT_ROW_KEYS
        } else if paid {
            ensure!(
                raws.iter().all(|raw| is_economic_enrollment(raw)),
                "ordinary economic registration requires both credentials and the applicable fee source"
            );
            paid_enrollment::ROW_KEYS
        } else if atomic {
            FIRST_ENROLLMENT_ROW_KEYS
        } else {
            ORIGIN_REGISTRATION_ROW_KEYS
        };
        ensure!(
            !raws.is_empty()
                && raws.len() <= budget.transactions
                && raws.len() <= budget.access_keys / row_keys,
            "registration row count exceeds plan resources"
        );
        let mut size = 0usize;
        let mut approved_max_bytes = budget.transaction_bytes;
        for raw in &raws {
            size = size
                .checked_add(raw.len())
                .context("registration body overflow")?;
            ensure!(
                (raw.len() <= budget.transaction_bytes
                    || permits_expanded_registration_row(&context, raw))
                    && size <= budget.body_bytes,
                "registration body exceeds budget"
            );
            approved_max_bytes = approved_max_bytes.max(raw.len());
        }
        if supports_deferred_enrollment(&context)
            && raws.iter().any(|r| reward_packet::is_packet(r))
        {
            use paid_enrollment::settlement::Settlement;
            let mut settlements = Vec::with_capacity(raws.len());
            let mut access = Vec::new();
            for raw in &raws {
                let (checked, keys) = Settlement::prepare(&context, owner, raw)?;
                access.extend(keys);
                settlements.push(checked);
            }
            paid_enrollment::merge_access(&mut access);
            let plan = BatchPlan::from_reviewed_origin(
                context,
                raws,
                access,
                PlanBudget {
                    transaction_bytes: approved_max_bytes,
                    ..budget
                },
                ReviewedOrigin(()),
            )?;
            return Ok(Self {
                plan,
                rows: OriginRows(Vec::new(), settlements),
            });
        }
        let mut rows = Vec::with_capacity(raws.len());
        let mut access = Vec::with_capacity(raws.len() * row_keys);
        let mut unique = UniqueOrigins::default();
        let commands = raws
            .iter()
            .filter(|raw| !is_first_enrollment(raw) && !is_economic_enrollment(raw))
            .map(|raw| {
                let (signed, command) = SignedUcaRegistrationV1::decode_command(raw)?;
                ensure!(
                    command == RegistrationCommand::ClaimOrigin
                        || (!atomic && command == RegistrationCommand::Register),
                    "registration command is not active under these rules"
                );
                Ok((signed, command))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut authorized = if commands.is_empty() {
            Vec::new()
        } else {
            owner.verify_registration_batch(
                commands,
                context.chain_id,
                context.genesis_config_commitment,
                context.height,
            )?
        }
        .into_iter();
        for (index, raw) in raws.iter().enumerate() {
            if is_first_enrollment(raw) || is_economic_enrollment(raw) {
                ensure!(atomic, "first enrollment rules are not active");
                let packet = reward_packet::is_packet(raw)
                    .then(|| reward_packet::decode(raw))
                    .transpose()?;
                let (signed, payment) = if is_economic_enrollment(raw) {
                    ensure!(
                        paid || founder,
                        "economic enrollment is unavailable under these rules"
                    );
                    if supports_deferred_enrollment(&context) {
                        ensure!(
                            packet.is_none(),
                            "expected the signed application without a reward packet"
                        );
                    }
                    if let Some(evidence) = &packet {
                        ensure!(paid && !founder, "reward outside paid enrollment");
                        paid_enrollment::check_reward_context(&context, index, evidence)?;
                        ensure!(
                            evidence.recovery_proofs.is_some(),
                            "reward admission requires both recovery proofs"
                        );
                    }
                    let economic = SignedEconomicEnrollmentV1::decode(
                        packet.as_ref().map_or(raw.as_slice(), |v| v.request),
                    )?;
                    ensure!(
                        economic.founder_asset_account.is_some() == founder,
                        "founder receiving account mode differs from the active height"
                    );
                    let (first, binding) = economic.check_shape()?;
                    (first, Some((economic, binding)))
                } else {
                    (SignedUcaFirstEnrollmentV1::decode(raw)?, None)
                };
                if founder {
                    ensure!(
                        signed.intent.device_scope
                            == ApplicationGrantSelectorV1::novonet_self_device(
                                context.chain_id,
                                context.genesis_config_commitment,
                                signed.intent.registration.identity.clone(),
                                &signed.device_public_key,
                            ) && signed.intent.expires_at_height == APPLICATION_GRANT_NO_EXPIRY,
                        "founder initialization requires a perpetual self-authorized NOVONET device"
                    );
                }
                let proof = if let Some((envelope, _)) = &payment {
                    owner.verify_paid_first_enrollment(
                        envelope,
                        context.chain_id,
                        context.genesis_config_commitment,
                        context.height,
                    )?
                } else {
                    owner.verify_first_enrollment(
                        signed,
                        context.chain_id,
                        context.genesis_config_commitment,
                        context.height,
                    )?
                };
                let origin = UcaOriginV1 {
                    height: context.height,
                    index: u32::try_from(index)?,
                };
                unique.insert(&proof.intent().registration, origin)?;
                access.extend(first_enrollment_declarations(
                    proof.intent(),
                    proof.device_public_key(),
                    origin,
                    payment.is_some(),
                    founder,
                    supports_phone_recovery(&context),
                )?);
                let paid = if let Some((signed, binding)) = payment {
                    if founder {
                        access.extend(founder_declarations(
                            &context,
                            &binding,
                            signed.treasury_account,
                            proof.intent_digest(),
                        )?);
                    }
                    if let Some(packet) = &packet {
                        ensure!(
                            supports_phone_recovery(&context) && raws.len() == 1,
                            "reward requires one B2 enrollment"
                        );
                        let mut verified = PaidEnrollment::verify(owner, signed, &proof, binding)?;
                        verified.check_reward_signatures(owner, packet)?;
                        verified.prepare_reward_proofs(owner, packet, context.height)?;
                        access.extend(paid_enrollment::reward_access(packet)?);
                        access.extend(paid_enrollment::reward_writes(
                            packet,
                            &verified.binding,
                            proof.intent_digest(),
                        )?);
                        Some(verified)
                    } else {
                        if supports_deferred_enrollment(&context) {
                            access.extend(paid_enrollment::deferred_access(
                                &context, &signed, &binding, origin,
                            )?);
                        } else if paid {
                            access.extend(paid_enrollment::declarations(
                                &context, &signed, &binding, origin,
                            )?);
                        }
                        Some(PaidEnrollment::verify(owner, signed, &proof, binding)?)
                    }
                } else {
                    None
                };
                rows.push(AuthorizedRow {
                    proof: RegistrationProof::FirstEnrollment {
                        proof,
                        request_hash: Sha256::digest(raw).into(),
                        paid,
                    },
                    origin,
                    claim: None,
                });
                continue;
            }
            let proof = authorized
                .next()
                .context("missing verified registration row")?;
            let command = proof.command();
            let claim = match command {
                RegistrationCommand::Register => None,
                RegistrationCommand::ClaimOrigin => {
                    let verified = verify_origin_claim(&proof, &context, trust)?;
                    ensure!(
                        verified.origin.height <= context.parent_height,
                        "origin must precede claim block"
                    );
                    Some(verified)
                }
                RegistrationCommand::ClaimNumber => unreachable!(),
            };
            let origin = match &claim {
                Some(claim) => claim.origin,
                None => UcaOriginV1 {
                    height: context.height,
                    index: u32::try_from(index)?,
                },
            };
            unique.insert(proof.intent(), origin)?;
            access.extend(row_declarations(proof.intent(), command, origin)?);
            rows.push(AuthorizedRow {
                proof: RegistrationProof::Legacy(proof),
                origin,
                claim,
            });
        }
        if paid {
            paid_enrollment::merge_access(&mut access);
        }
        let plan = BatchPlan::from_reviewed_origin(
            context,
            raws,
            access,
            PlanBudget {
                transaction_bytes: approved_max_bytes,
                ..budget
            },
            ReviewedOrigin(()),
        )?;
        Ok(Self {
            plan,
            rows: OriginRows(rows, Vec::new()),
        })
    }
    pub(crate) fn plan(&self) -> &BatchPlan {
        &self.plan
    }
    pub(crate) fn begin_capture(
        self,
        budget: CaptureBudget,
    ) -> Result<(BoundBatchCapture, OriginRows)> {
        Ok((self.plan.begin_capture(budget)?, self.rows))
    }
}

fn founder_domain(
    context: &BatchContext,
    binding: &EnrollmentAccountIntent,
    treasury: AccountId,
) -> Result<Domain> {
    let owner = binding
        .founder_asset_account
        .context("missing founder account")?;
    ensure!(
        supports_phone_recovery(context)
            && context.height == 1
            && binding.chain_id == context.chain_id
            && binding.genesis == context.genesis_config_commitment
            && matches!(owner, AccountId::Bytes32(_))
            && matches!(treasury, AccountId::Bytes32(_))
            && owner == binding.receiving_account()?
            && owner != treasury,
        "invalid private founder domain or asset roles"
    );
    Ok(Domain {
        chain: context.chain_id,
        signing_domain: context.genesis_config_commitment,
        founder_binding: private_nov_owner_reference(&owner),
        treasury_binding: private_nov_owner_reference(&treasury),
    })
}

pub(crate) fn founder_declarations(
    context: &BatchContext,
    binding: &EnrollmentAccountIntent,
    treasury: AccountId,
    request: NodeHash,
) -> Result<Vec<DeclaredAccess>> {
    let domain = founder_domain(context, binding, treasury)?;
    let mut access = paid_enrollment::credential_access(binding, FOUNDER_UCA_ORIGIN, true)?;
    access.extend(
        h1::keys(&domain, request)?
            .into_iter()
            .map(|key| DeclaredAccess {
                may_put: key != h1::PIN,
                key,
                may_delete: false,
            }),
    );
    Ok(access)
}

fn stage_founder_receiving(
    input: &OwnedBatchInput,
    context: &BatchContext,
    proof: &VerifiedUcaFirstEnrollmentV1,
    payment: &PaidEnrollment,
    request_hash: NodeHash,
    origin: UcaOriginV1,
) -> Result<Vec<StateChange>> {
    let domain = founder_domain(context, &payment.binding, payment.treasury)?;
    let id = &proof.intent().registration;
    let founder = GenesisFounderAuthorityV1 {
        identity: id.identity.as_str().to_owned(),
        identity_key_ref: id.primary_key_ref.to_vec(),
        asset_account: payment.binding.receiving_account()?.as_bytes().to_vec(),
        asset_key_ref: payment.binding.receiving_key_ref,
    };
    let expected = h1::approval(&domain, &founder, proof.device_public_key())?;
    let mut writes = h1::bind(&domain, proof.intent_digest(), origin, expected, |key| {
        Ok(input.read(key)?.map(|v| v.to_vec()))
    })?;
    for access in paid_enrollment::credential_access(&payment.binding, origin, true)? {
        ensure!(
            input.read(&access.key)?.is_none(),
            "receiving credential already registered"
        );
    }
    writes.extend(payment.credential_changes(origin, request_hash)?);
    Ok(writes)
}

pub(crate) fn first_enrollment_declarations(
    intent: &UcaFirstEnrollmentIntentV1,
    device_public_key: &[u8],
    origin: UcaOriginV1,
    economic: bool,
    founder: bool,
    phone_recovery: bool,
) -> Result<Vec<DeclaredAccess>> {
    let registration = &intent.registration;
    let mut access = row_declarations(registration, RegistrationCommand::Register, origin)?;
    let grants = initial_device_grants(intent, device_public_key, economic, founder)?;
    if phone_recovery {
        access.extend(
            enrollment_phone_reference(&grants, intent, device_public_key)?
                .map(|(key, _)| phone_recovery::declaration(key)),
        );
    }
    for intent in grants {
        let grant = ApplicationGrantAccessV1::new(intent.selector)?;
        access.extend_from_slice(grant.first_enrollment_declarations());
    }
    Ok(access)
}

pub(crate) fn enrollment_phone_reference(
    grants: &[novovm_protocol::uca_application::ApplicationGrantIntentV1],
    intent: &UcaFirstEnrollmentIntentV1,
    device_public_key: &[u8],
) -> Result<Option<(Vec<u8>, NodeHash)>> {
    let registration = &intent.registration;
    let chat = ApplicationGrantSelectorV1::novochat_self_device(
        registration.chain_id,
        registration.genesis,
        registration.identity.clone(),
        device_public_key,
    );
    if grants.iter().any(|grant| grant.selector == chat) {
        let key = phone_recovery::key(chat.chain_id, &chat.genesis, &chat.identity)?;
        return Ok(Some((key, chat.device)));
    }
    Ok(None)
}

pub(crate) fn initial_device_grants(
    intent: &UcaFirstEnrollmentIntentV1,
    device_public_key: &[u8],
    economic: bool,
    founder: bool,
) -> Result<Vec<novovm_protocol::uca_application::ApplicationGrantIntentV1>> {
    if economic {
        Ok(intent.economic_device_grants(device_public_key, founder)?)
    } else {
        Ok(vec![intent.first_grant()?])
    }
}

/// Bind a verified credential to its actual position. Both live capture and
/// the private settlement planner use this encoding. The caller must reserve
/// every key against the same parent, including unused identity page tails.
pub(crate) fn origin_changes(
    registration: &UcaRegistrationIntentV1,
    origin: UcaOriginV1,
) -> Result<[StateChange; 2]> {
    let id = registration.identity.as_str();
    let chain = registration.chain_id;
    let genesis = &registration.genesis;
    Ok([
        StateChange::Put {
            key: identity_origin_key(chain, genesis, id)?,
            value: origin.to_bytes().to_vec(),
        },
        StateChange::Put {
            key: origin_identity_key(chain, genesis, origin)?,
            value: id.as_bytes().to_vec(),
        },
    ])
}

pub(crate) fn private_enrollment_records(
    proof: &VerifiedUcaFirstEnrollmentV1,
    origin: UcaOriginV1,
    enrollment_hash: NodeHash,
    timestamp: u64,
) -> Result<Vec<StateChange>> {
    let intent = proof.intent();
    let id = &intent.registration;
    ensure!(
        proof.height() == origin.height && (origin.height != 1 || origin == FOUNDER_UCA_ORIGIN),
        "wrong enrollment proof position"
    );
    let mut changes = initial_identity_changes(
        id,
        proof.root_public_key(),
        enrollment_hash,
        UcaKeyProofType::NativeFirstEnrollmentV1,
        timestamp,
    )?;
    changes.extend(origin_changes(id, origin)?);
    let grants =
        initial_device_grants(intent, proof.device_public_key(), true, origin.height == 1)?;
    if let Some((key, device)) =
        enrollment_phone_reference(&grants, intent, proof.device_public_key())?
    {
        changes.push(StateChange::Put {
            key,
            value: device.to_vec(),
        });
    }
    for grant in grants {
        changes.extend(
            ApplicationGrantAccessV1::new(grant.selector.clone())?.initial_grant_changes(&grant)?,
        );
    }
    Ok(changes)
}

pub(crate) fn first_enrollment_receipt(
    request_hash: NodeHash,
    intent_digest: NodeHash,
    grant_id: NodeHash,
    origin: UcaOriginV1,
) -> Vec<u8> {
    [
        b"NUIE\x04".as_slice(),
        &request_hash,
        &intent_digest,
        &grant_id,
        &origin.to_bytes(),
    ]
    .concat()
}

pub(crate) fn enrollment_receipt(
    context: &BatchContext,
    enrollment_id: NodeHash,
    intent_digest: NodeHash,
    grant_id: NodeHash,
    transaction: UcaOriginV1,
) -> Vec<u8> {
    if !is_economic_enrollment_profile(context) {
        return first_enrollment_receipt(enrollment_id, intent_digest, grant_id, transaction);
    }
    [
        b"NUIE\x05".as_slice(),
        &enrollment_id,
        &intent_digest,
        &grant_id,
        &ProofPositionV2::identity(transaction).to_bytes(),
        &ProofPositionV2::receiving(transaction).to_bytes(),
    ]
    .concat()
}

impl OriginRows {
    pub(crate) fn finish(self, input: OwnedBatchInput) -> OriginInput {
        OriginInput { input, rows: self }
    }
}

#[derive(Default)]
pub(crate) struct UniqueOrigins {
    identities: BTreeSet<String>,
    positions: BTreeSet<[u8; 12]>,
}
impl UniqueOrigins {
    pub(crate) fn insert(
        &mut self,
        intent: &UcaRegistrationIntentV1,
        origin: UcaOriginV1,
    ) -> Result<()> {
        ensure!(
            self.identities.insert(intent.identity.as_str().to_owned())
                && self.positions.insert(origin.to_bytes()),
            "registration batch repeats an identity or an origin"
        );
        Ok(())
    }
}

pub(crate) fn row_declarations(
    intent: &UcaRegistrationIntentV1,
    command: RegistrationCommand,
    origin: UcaOriginV1,
) -> Result<Vec<DeclaredAccess>> {
    ensure!(
        command != RegistrationCommand::ClaimNumber,
        "sequential number claim in origin batch"
    );
    let id = intent.identity.as_str();
    let mut access = record_pages::declarations(
        &identity_prefix(intent.chain_id, &intent.genesis, id)?,
        8192,
        command == RegistrationCommand::Register,
    )?;
    access.push(DeclaredAccess {
        key: identity_number_key(intent.chain_id, &intent.genesis, id)?,
        may_put: false,
        may_delete: false,
    });
    access.push(DeclaredAccess {
        key: identity_origin_key(intent.chain_id, &intent.genesis, id)?,
        may_put: true,
        may_delete: false,
    });
    access.push(DeclaredAccess {
        key: origin_identity_key(intent.chain_id, &intent.genesis, origin)?,
        may_put: true,
        may_delete: false,
    });
    Ok(access)
}

pub(crate) fn receipt(digest: NodeHash, origin: UcaOriginV1) -> Vec<u8> {
    let mut receipt = Vec::with_capacity(49);
    receipt.extend_from_slice(b"NUIE\x03");
    receipt.extend_from_slice(&digest);
    receipt.extend_from_slice(&origin.to_bytes());
    receipt
}

impl OriginInput {
    pub(crate) fn plan(&self) -> &BatchPlan {
        self.input.plan()
    }
    pub(crate) fn execute(self) -> Result<ExecutedRegistration> {
        let context = self.input.plan().context();
        ensure!(
            context.parent_state_root == self.input.state_input().parent_root()
                && supports_origin_registration(context),
            "origin capture domain mismatch"
        );
        let mut changes = Vec::new();
        if !self.rows.1.is_empty() {
            ensure!(self.rows.0.is_empty(), "mixed settlement and identity");
            return paid_enrollment::settlement::Settlement::execute(self.rows.1, self.input);
        }
        let mut receipts = Vec::with_capacity(self.rows.0.len());
        let mut reservation: Option<StateChange> = None;
        for row in self.rows.0 {
            let intent = match &row.proof {
                RegistrationProof::Legacy(proof) => proof.intent(),
                RegistrationProof::FirstEnrollment { proof, .. } => &proof.intent().registration,
            };
            let id = intent.identity.as_str();
            let forward = identity_origin_key(intent.chain_id, &intent.genesis, id)?;
            let reverse = origin_identity_key(intent.chain_id, &intent.genesis, row.origin)?;
            if let (RegistrationProof::Legacy(proof), Some(claim)) = (&row.proof, &row.claim) {
                verify_original_binding(&self.input, proof, claim)?;
            }
            if self
                .input
                .read(&identity_number_key(intent.chain_id, &intent.genesis, id)?)?
                .is_some()
                || self.input.read(&forward)?.is_some()
            {
                return Err(IdentityAlreadyRegistered.into());
            }
            ensure!(
                self.input.read(&reverse)?.is_none(),
                "UCA origin already assigned to an identity"
            );
            receipts.push(match &row.proof {
                RegistrationProof::Legacy(proof) => {
                    if row.claim.is_none() {
                        changes.extend(register_identity(
                            proof,
                            self.input.state_input(),
                            context,
                        )?);
                    }
                    receipt(proof.proof_id(), row.origin)
                }
                RegistrationProof::FirstEnrollment {
                    proof,
                    request_hash,
                    paid,
                } => {
                    if supports_founder_enrollment(context) {
                        changes.extend(stage_founder_receiving(
                            &self.input,
                            context,
                            proof,
                            paid.as_ref()
                                .context("missing signed founder receiving proof")?,
                            *request_hash,
                            row.origin,
                        )?);
                    } else if let Some(payment) = paid {
                        let raw = self
                            .input
                            .plan()
                            .canonical_transaction(row.origin.index as usize)?;
                        ensure!(
                            NodeHash::from(Sha256::digest(&raw)) == *request_hash,
                            "wrong captured enrollment"
                        );
                        if supports_deferred_enrollment(context) {
                            let (writes, next) = payment.stage_deferred(
                                context,
                                row.origin,
                                *request_hash,
                                proof.intent_digest(),
                                |key| {
                                    if let Some(StateChange::Put { key: k, value }) = &reservation {
                                        if k.as_slice() == key {
                                            return Ok(Some(value.clone()));
                                        }
                                    }
                                    Ok(self.input.read(key)?.map(|v| v.to_vec()))
                                },
                            )?;
                            let StateChange::Put { key, .. } = &next else {
                                anyhow::bail!("missing reservation counter");
                            };
                            if let Some(StateChange::Put { key: previous, .. }) = &reservation {
                                ensure!(previous == key, "changed reservation counter");
                            }
                            reservation = Some(next);
                            changes.extend(writes);
                        } else {
                            let packet = reward_packet::decode(&raw)?;
                            // Supply and current viewing credentials must be authenticated
                            // before deriving either HPKE verifier instance. Never take
                            // instance words directly from a prover or a transport hint.
                            let instances =
                                payment.check_reward_parent(context, &packet, |key| {
                                    Ok(self.input.read(key)?.map(|v| v.to_vec()))
                                })?;
                            ensure!(
                                instances[0][0] == u128::from(context.chain_id)
                                    && instances[0][1..3] == instances[1][1..3]
                                    && instances[0][9..11] != instances[1][9..11],
                                "inconsistent recovery domains or duplicate reward commitment"
                            );
                            changes.extend(payment.stage_reward(
                                instances,
                                &packet,
                                proof.intent_digest(),
                                *request_hash,
                                |key| Ok(self.input.read(key)?.map(|v| v.to_vec())),
                            )?);
                        }
                    }
                    changes.extend(stage_new_identity(
                        intent,
                        proof.height(),
                        proof.root_public_key(),
                        *request_hash,
                        UcaKeyProofType::NativeFirstEnrollmentV1,
                        self.input.state_input(),
                        context,
                    )?);
                    let grants = initial_device_grants(
                        proof.intent(),
                        proof.device_public_key(),
                        paid.is_some(),
                        supports_founder_enrollment(context),
                    )?;
                    if supports_phone_recovery(context) {
                        if let Some((key, device)) = enrollment_phone_reference(
                            &grants,
                            proof.intent(),
                            proof.device_public_key(),
                        )? {
                            ensure!(
                                self.input.read(&key)?.is_none(),
                                "phone recovery reference already assigned"
                            );
                            changes.push(StateChange::Put {
                                key,
                                value: device.to_vec(),
                            });
                        }
                    }
                    for intent in grants {
                        let grant = ApplicationGrantAccessV1::new(intent.selector.clone())?;
                        changes.extend(
                            grant
                                .stage_first_enrollment_grant(self.input.state_input(), &intent)?,
                        );
                    }
                    enrollment_receipt(
                        context,
                        *request_hash,
                        proof.intent_digest(),
                        proof.intent().device_scope.grant_id()?,
                        row.origin,
                    )
                }
            });
            changes.extend(origin_changes(intent, row.origin)?);
        }
        changes.extend(reservation);
        Ok(ExecutedRegistration {
            effects: self.input.stage(&changes)?,
            receipts,
        })
    }
}

fn verify_original_binding(
    input: &OwnedBatchInput,
    proof: &VerifiedUcaRegistrationV1,
    claim: &VerifiedOriginClaim,
) -> Result<()> {
    let intent = proof.intent();
    let context = input.plan().context();
    let access = IdentityAccessV1::new(intent.chain_id, &intent.genesis, intent.identity.as_str())?;
    let identity = access
        .read(
            input.state_input(),
            context.parent_state_root,
            context.parent_height,
        )?
        .context("origin claim requires an existing identity")?;
    let binding = access.original_binding(input.state_input(), true)?;
    ensure!(
        identity.status == IdentityStatusV1::Active
            && identity.primary_key_ref == intent.primary_key_ref
            && binding.public_key == proof.public_key(),
        "origin claim does not match active original identity owner"
    );
    match claim.registration_digest {
        Some(digest) => ensure!(
            binding.proof_type == UcaKeyProofType::NativeRegistrationV1
                && binding.proof_payload.as_slice() == digest,
            "origin evidence differs from original registration"
        ),
        None => ensure!(
            binding.proof_type == UcaKeyProofType::GenesisInitializationV1
                && claim.origin.height == 0
                && binding.proof_payload.as_slice() == crate::native_pipeline::service::config::uca_genesis::verified_initialization_commitment(&intent.genesis, proof.public_key()),
            "origin evidence differs from original genesis binding"
        ),
    }
    Ok(())
}
