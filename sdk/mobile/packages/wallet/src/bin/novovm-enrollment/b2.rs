//! Installed Windows B2 approval. JSON never carries private keys or signing bytes.
use super::{node, Input, Received};
use anyhow::{ensure, Context, Result};
use novovm_node::native_pipeline::{
    consensus::business_activation::GenesisB2,
    service::{
        client::operator::deliver_b2_once, config::uca_genesis::UcaGenesisManifestV2,
        network::InstalledUcaAuthority,
    },
};
use novovm_protocol::{
    native_economics::{reward::packet, SignedEconomicEnrollmentV1},
    native_query::AccountId,
    uca_receiving_number::UcaReceivingNumberV2,
    uca_spend::AssetSpendIntentV3,
};
use novovm_wallet::{
    enrollment_reward::installed::{BusinessActivationConfig, InstalledEnrollment},
    native::{
        certified_k13::windows::{EnrolledPayment, RetainedPayment, SpendSource},
        funding::{IncomeSource, ReviewedIncome},
        verify_current_view_at, InstalledNovRecipientState, PrivatePaymentProofSessions,
        ReviewedParent,
    },
    NovViewingKeyClaimV2, SignedNovViewingKey,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fmt::Write, path::PathBuf, time::Instant};
type Hash = [u8; 32];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contact {
    number: String,
    account: Hash,
    epoch: u64,
    viewing_public: Hash,
    nullifier_commitment: Hash,
    controller: Vec<u8>,
    signature: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delivery {
    client: PathBuf,
    client_sha256: Hash,
    packet_sha256: Option<Hash>,
    receipt: Option<Hash>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    manifest: PathBuf,
    parent: ReviewedParent,
    recipient: Contact,
    amount_atoms: String,
    max_fee_atoms: String,
    nonce: u64,
    reward_sha256: Option<Hash>,
    delivery: Option<Delivery>,
}

pub(super) fn check_action(input: &Input) -> Result<()> {
    let action = input.action.as_str();
    if !action.starts_with("b2-") {
        ensure!(
            input.payment.is_none()
                && input.received.is_some() == (action == "received-inventory")
                && (input.received.is_none() || input.node_enrollment.is_none()),
            "invalid payment scope"
        );
        return Ok(());
    }
    let lookup = action == "b2-retained";
    ensure!(
        input.node_enrollment.is_none()
            && input.signature.is_none()
            && input.digest.is_some() == (lookup || action == "b2-resume-proof"),
        "unexpected B2 input"
    );
    if action == "b2-contact" || lookup {
        ensure!(
            input.payment.is_none() && input.received.is_none() && input.activation.is_none(),
            "unexpected contact input"
        );
        return Ok(());
    }
    let req = input.payment.as_ref().context("missing payment")?;
    let deliver = matches!(action, "b2-pay" | "b2-submit-payment");
    ensure!(
        deliver || matches!(action, "b2-review" | "b2-resume-proof"),
        "invalid B2 action"
    );
    ensure!(
        deliver == req.delivery.is_some()
            && req.delivery.as_ref().is_none_or(|route| {
                let resume = action == "b2-submit-payment";
                route.client.is_absolute()
                    && route.packet_sha256.is_some() == resume
                    && route.receipt.is_some() == resume
            })
            && (req.reward_sha256.is_some() ^ input.received.is_some())
            && req.manifest.is_absolute()
            && (input.activation.is_some() || (action == "b2-review" && input.received.is_none())),
        "invalid B2 source, route or certificate"
    );
    Ok(())
}

impl Received {
    pub(super) fn income(&self) -> Result<ReviewedIncome<'_>> {
        let source = match (
            self.archive.as_deref(),
            self.retained_payment.as_deref(),
            self.retained_batch.as_deref(),
        ) {
            (Some(p), None, None) if p.is_absolute() => IncomeSource::Archive(p),
            (None, Some(p), None) if p.is_absolute() => IncomeSource::RetainedPayment(p),
            (None, None, Some(paths))
                if paths.len() > 1 && paths.iter().all(|p| p.is_absolute()) =>
            {
                IncomeSource::RetainedBatch(paths)
            }
            _ => anyhow::bail!("expected exactly one absolute payment source"),
        };
        Ok(ReviewedIncome {
            source,
            parent: &self.parent,
            signed_packet_sha256: self.signed_packet_sha256,
            transaction: self.transaction,
            output: self.output,
            expected_atoms: self.expected_atoms.parse()?,
        })
    }
}

// Interactive local approval. Never accept a confirmation over JSON stdin.
fn confirm(sender: &str, plan: &EnrolledPayment<'_>, intent: &AssetSpendIntentV3) -> Result<()> {
    let number = plan.number;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            owner: *mut std::ffi::c_void,
            text: *const u16,
            title: *const u16,
            flags: u32,
        ) -> i32;
    }
    // Retain the interactive console requirement. Never read approval from stdin.
    let _console = std::fs::File::open("CONIN$")?;
    ensure!(
        !sender.is_empty()
            && !number.is_empty()
            && sender
                .bytes()
                .chain(number.bytes())
                .all(|b| b.is_ascii_digit())
            && intent.amount == plan.amount
            && intent.max_fee <= plan.max_fee,
        "invalid payment review"
    );
    let mut out = String::new();
    let show = |n: u128| format!("{}.{:09}", n / 1_000_000_000, n % 1_000_000_000);
    writeln!(
        out,
        "付款账户 UCA {sender}\n收款号 {number}\n支付 {} NOV\n手续费上限 {} NOV\n链 {chain} · 高度 {} · 授权版本 {}",
        show(intent.amount),
        show(intent.max_fee),
        intent.not_before_height,
        intent.authorization_epoch,
        chain = intent.chain_id
    )?;
    // Use the source already opened by EnrolledPayment::review. Never show
    // a path or add this local input information to the public transaction.
    match &plan.source {
        SpendSource::Reward { .. } => writeln!(out, "资金来源：开户奖励")?,
        SpendSource::Received(row) => {
            let source = match row.output {
                0 => "实际收款",
                1 => "付款找零",
                _ => anyhow::bail!("unexpected payment source"),
            };
            let height = row
                .parent
                .height
                .checked_add(1)
                .context("invalid payment height")?;
            writeln!(
                out,
                "资金来源：{source} {} NOV · H{height} · 交易序号 {} · 输出 {}",
                show(row.expected_atoms),
                row.transaction,
                row.output
            )?;
        }
    }
    out.push_str("\n本次付款公开资产公钥。同一公钥的付款可关联，默认账户可关联到 UCA。\n\n确认向上述收款号付款吗？");
    let text: Vec<u16> = out.encode_utf16().chain([0]).collect();
    let title: Vec<u16> = "NOV 钱包 · 确认付款".encode_utf16().chain([0]).collect();
    // MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2. Enter defaults to No.
    // SAFETY: both NUL-terminated buffers live until the modal call returns.
    let decision =
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), 0x124) };
    ensure!(decision != 0, "payment confirmation unavailable");
    ensure!(decision == 6, "approval rejected");
    Ok(())
}

pub(super) fn run(
    input: &Input,
    owner: &InstalledEnrollment<'_>,
    binding: &novovm_protocol::native_economics::EnrollmentAccountIntent,
    activation: Option<&BusinessActivationConfig>,
) -> Result<Value> {
    let started = Instant::now();
    let mut state =
        InstalledNovRecipientState::open(&input.profile, &input.pin, &node::state_base()?)?;
    let (parent, capacity) = state.b2_parent_capacity()?;
    // Signing and resuming use the SDK's owner check. Only inspection commands
    // need to authenticate the enrollment and open a directory here.
    let (bytes, packet, signed);
    let mut inspection = None;
    if matches!(
        input.action.as_str(),
        "b2-contact" | "b2-review" | "b2-retained"
    ) {
        ensure!(owner.identity_status()?.1, "missing identity delivery");
        bytes = owner.delivered_packet()?;
        packet = packet::decode(&bytes)?;
        ensure!(
            packet.request == owner.reviewed_request,
            "different enrollment"
        );
        signed = SignedEconomicEnrollmentV1::decode(packet.request)?;
        let (first, _) = signed.check_shape()?;
        let mut directory = InstalledUcaAuthority::open(&input.profile, &input.pin)?;
        let (identity, _) = directory
            .finalized_enrollment_identity(packet.request)?
            .context("unconfirmed identity")?;
        ensure!(
            identity.origin == packet.context.position
                && identity.device_scope == first.intent.device_scope
                && directory.permits_uca_peer(&identity.number, &first.device_public_key)?,
            "inactive owner"
        );
        let runtime = state.viewing_credential_runtime()?;
        let payer = binding.receiving_account()?;
        let at = state.read_account(&payer)?;
        ensure!(
            at.state_root == parent.state_root
                && at.block_hash == parent.block_hash
                && at.height == parent.height,
            "owner parent changed"
        );
        let view = SignedNovViewingKey {
            claim: &packet.claims[0],
            controller_public_key: &signed.receiving_public_key,
            signature: packet.signatures[0],
        };
        verify_current_view_at(
            &mut state,
            &runtime,
            packet.economic_pin,
            parent.state_root,
            &payer,
            &view,
        )?;
        if input.action == "b2-retained" {
            let id = input.digest.context("missing B2 record ID")?;
            if let Some((original, continuation)) =
                RetainedPayment::interrupted_parent(owner.directory, id, &at)?
            {
                return Ok(
                    json!({"scope":"local_only", "state":"interrupted_before_seal",
                    "parent":original,"current_parent":parent,"delivery_reserved":false,
                    "continuation_present":continuation,"requires_fresh_review":original != parent,
                    "finality":"unverified","resubmittable":false}),
                );
            }
            let (saved, reserved) =
                RetainedPayment::reopen_local(owner.directory, id, &at, &runtime)?;
            return Ok(
                json!({"parent":saved.parent,"packet_sha256":saved.packet_sha256,
                "receipt":saved.receipt,"retained_payment":saved.path,"delivery_reserved":reserved,
                "scope":"local_only","finality":"unverified","current_parent":parent,
                "state":if reserved {"delivery_unknown"} else if saved.parent != parent {
                    "stale_unsubmitted"
                } else {"sealed_unsubmitted"}}),
            );
        }
        let original: Hash = Sha256::digest(&*bytes).into();
        if input.action == "b2-contact" {
            state.read_local_enrollment_reward(&at, &bytes)?;
            // The verified enrollment already fixes the position. Resolving
            // it checks the reverse index and the current controller once.
            let number = UcaReceivingNumberV2::for_enrollment(identity.origin);
            let account = directory.resolve_receiving_number(&number.to_string())?;
            ensure!(
                account.position == number.receiving()
                    && account.public_key == signed.receiving_public_key
                    && account.account == payer
                    && account.certified_height == parent.height
                    && account.state_root == parent.state_root,
                "receiving account differs"
            );
            // Only the controller-signed public credential is shared with the local host.
            return Ok(
                json!({"parent":parent,"capacity":capacity,"reward_sha256":original,
            "contact":{"number":account.number,"account":payer.as_bytes(),
            "epoch":view.claim.authorization_epoch,"viewing_public":view.claim.viewing_public_key,
            "nullifier_commitment":view.claim.nullifier_key_commitment,
            "controller":view.controller_public_key,"signature":view.signature}}),
            );
        }

        inspection = Some((directory, &bytes, runtime, at, original, &packet, view));
    }
    let req = input.payment.as_ref().context("missing payment")?;
    ensure!(req.parent == parent, "reviewed parent changed");
    let dest = &req.recipient;
    let claim = NovViewingKeyClaimV2 {
        chain_id: binding.chain_id,
        genesis: binding.genesis,
        account: AccountId::Bytes32(dest.account),
        authorization_epoch: dest.epoch,
        viewing_public_key: dest.viewing_public,
        nullifier_key_commitment: dest.nullifier_commitment,
    };
    let amount = req.amount_atoms.parse::<u128>()?;
    let max_fee = req.max_fee_atoms.parse::<u128>()?;
    ensure!(
        amount > 0 && req.nonce != u64::MAX,
        "invalid amount or nonce"
    );
    let source = match (&input.received, req.reward_sha256) {
        (None, Some(hash)) => SpendSource::Reward {
            packet_sha256: hash,
        },
        (Some(row), None) if row.manifest == req.manifest && matches!(row.output, 0 | 1) => {
            SpendSource::Received(row.income()?)
        }
        _ => anyhow::bail!("incorrect B2 source"),
    };
    let manifest = UcaGenesisManifestV2::read_file(&req.manifest)?;
    ensure!(
        manifest.signing_domain_for_version(4)? == binding.genesis,
        "different B2 manifest"
    );
    let genesis = GenesisB2::from_manifest(&manifest)?;
    let recipient = SignedNovViewingKey {
        claim: &claim,
        controller_public_key: &dest.controller,
        signature: &dest.signature,
    };
    if let Some((directory, bytes, runtime, at, original, packet, view)) = inspection {
        let payer = at.account;
        let resolved = directory.resolve_receiving_number(&dest.number)?;
        ensure!(
            resolved.number == dest.number
                && resolved.account == AccountId::Bytes32(dest.account)
                && resolved.certified_height == parent.height
                && resolved.state_root == parent.state_root
                && resolved.public_key == dest.controller
                && payer != resolved.account,
            "recipient mismatch"
        );
        verify_current_view_at(
            &mut state,
            &runtime,
            packet.economic_pin,
            parent.state_root,
            &claim.account,
            &recipient,
        )?;
        use novovm_node::native_pipeline::business::direct_nov_fee::FeeRoundingV2;
        use novovm_protocol::native_arithmetic::bounded_proportional_fee;
        use novovm_wallet::native::funding::{recover_enrollment_reward_at, ExistingAccountView};
        // A pre-activation review can quote the certified genesis fee. Never
        // ignore a supplied certificate, even for an enrollment reward.
        let rules = activation
            .map(|cert| state.verified_b2_rules(&genesis, cert))
            .transpose()?;
        if let Some(rules) = &rules {
            ensure!(
                rules.b2_capacity() == Some(capacity),
                "B2 certificate capacity mismatch"
            );
        }
        let fee = manifest
            .genesis
            .policy
            .amount_fee_v3
            .as_ref()
            .context("missing proportional fee")?;
        fee.validate()?;
        let charge = bounded_proportional_fee(
            amount,
            fee.rate_bps,
            fee.rounding == FeeRoundingV2::Ceil,
            fee.minimum_fee_units,
            fee.maximum_fee_units,
        );
        ensure!(charge <= max_fee, "B2 fee exceeds approval");
        let local = ExistingAccountView {
            chain_id: at.chain_id,
            genesis: &at.genesis,
            height: parent.height,
            state_root: &parent.state_root,
            account: &payer,
            viewing: owner.view,
            credential: view,
        };
        let holding = match &source {
            SpendSource::Reward { packet_sha256 } => {
                ensure!(*packet_sha256 == original, "reward packet mismatch");
                recover_enrollment_reward_at(
                    &mut state,
                    &runtime,
                    &local,
                    bytes,
                    packet.context.prior_count,
                )?
            }
            SpendSource::Received(income) => {
                state.read_local_enrollment_reward(&at, bytes)?;
                let cert = activation.context("missing payment certificate")?;
                let rules = rules.as_ref().context("missing payment rules")?;
                income.recover(&mut state, &runtime, &local, (rules, cert))?
            }
        };
        let change = holding
            .note
            .opening()
            .amount
            .checked_sub(amount)
            .and_then(|v| v.checked_sub(charge))
            .filter(|v| *v > 0)
            .context("insufficient change")?;
        let AccountId::Bytes32(account) = &payer else {
            anyhow::bail!("B2 requires UCA32");
        };
        let control = state.current_controller_membership(
            account,
            (at.height, at.block_hash, at.state_root),
            at.authorization_epoch,
            at.management_key_ref,
        )?;
        let depths = [holding.path_depth, control.length.len(), control.page.len()];
        ensure!(
            depths.iter().all(|&n| n <= usize::from(capacity)),
            "invalid certified B2 capacity"
        );
        // An uncertified quote reports balances and fees only. Do not open
        // a prover for it or infer payment readiness from a viewing runtime.
        if rules.is_some() {
            state
                .b2_proof_session()?
                .require_b2_prover_for_depth(capacity)?;
        }
        ensure!(
            state.b2_parent_capacity()? == (parent, capacity),
            "review parent changed"
        );
        return Ok(
            json!({"parent":parent,"capacity":capacity,"input_atoms":holding.note.opening().amount.to_string(),
            "amount_atoms":amount.to_string(),"fee_atoms":charge.to_string(),"change_atoms":change.to_string(),
            "certificate_verified":rules.is_some(),"prover_capability_checked":rules.is_some(),
            "recipient":dest.number,"current_depths":depths,"proof_prepared":false,
            "local_record_id":holding.payment_record_id(),
            "elapsed_ms":started.elapsed().as_millis(),"signed":false,"submitted":false}),
        );
    }
    let cert = activation.context("missing payment certificate")?;
    let plan = EnrolledPayment {
        wallet: owner,
        genesis: &genesis,
        certificate: cert,
        source,
        recipient: &recipient,
        number: &dest.number,
        amount,
        max_fee,
        nonce: req.nonce,
    };
    ensure!(
        state.b2_parent_capacity()? == (parent, capacity),
        "review parent changed"
    );

    match input.action.as_str() {
        "b2-resume-proof" => {
            let mut prover = state.b2_proof_session()?;
            let mut verifier = state.b2_proof_session()?;
            let payment = plan.resume_proof(
                &mut state,
                PrivatePaymentProofSessions {
                    prover: &mut prover,
                    verifier: &mut verifier,
                },
                input.digest.context("missing B2 record ID")?,
            )?;
            ensure!(payment.parent == parent, "resumed parent changed");
            Ok(
                json!({"packet_sha256":payment.packet_sha256,"receipt":payment.receipt,"parent":parent,
                "retained_payment":payment.path,"state":"sealed_unsubmitted",
                "elapsed_ms":started.elapsed().as_millis(),"submitted":false}),
            )
        }
        "b2-pay" => {
            let route = req.delivery.as_ref().context("missing payment route")?;
            let mut prover = state.b2_proof_session()?;
            let mut verifier = state.b2_proof_session()?;
            let sessions = PrivatePaymentProofSessions {
                prover: &mut prover,
                verifier: &mut verifier,
            };
            let mut approved = None;
            let (ready, payment) =
                plan.export_and_retain(&mut state, sessions, |sender, intent, public| {
                    ensure!(
                        public.anchor_height == parent.height
                            && public.anchor_block_hash == parent.block_hash
                            && public.anchor_state_root == parent.state_root,
                        "payment parent changed"
                    );
                    confirm(sender, &plan, intent)?;
                    approved = Some(Instant::now());
                    Ok(())
                })?;
            ensure!(payment.parent == parent, "retained parent changed");
            let seal_ms = approved.context("missing approval")?.elapsed().as_millis();
            let delivery = deliver_b2_once(&route.client, route.client_sha256, &parent, || {
                ready.reserve(&mut state, &parent)
            })?;
            Ok(
                json!({"packet_sha256":payment.packet_sha256,"receipt":payment.receipt,"parent":parent,
                "retained_payment":payment.path,"delivery":delivery,
                "approval_to_seal_ms":seal_ms,"elapsed_ms":started.elapsed().as_millis()}),
            )
        }
        "b2-submit-payment" => {
            let route = req.delivery.as_ref().context("missing route")?;
            ensure!(route.client.is_absolute(), "invalid route");
            let approved = plan.review_payment_delivery(
                &mut state,
                route.packet_sha256.context("missing packet digest")?,
                route.receipt.context("missing receipt")?,
            )?;
            deliver_b2_once(&route.client, route.client_sha256, &parent, || {
                approved.reserve(&mut state, &parent)
            })
        }
        _ => anyhow::bail!("unsupported operation"),
    }
}
