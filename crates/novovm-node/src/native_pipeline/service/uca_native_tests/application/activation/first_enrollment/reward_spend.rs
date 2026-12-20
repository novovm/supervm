//! Local wallet review over a reopened H2 head. Private openings never enter RPC.
mod delivery;
mod ten;
use super::{sign, MldsaKeyPair, MldsaRuntime};
use crate::native_pipeline::{
    business::{
        direct_nov_fee::DirectNovFeePolicy,
        nov_privacy::note_state::{self, private_allocations::view_authority},
        quoted_transfer::Account,
        uca_spend_state::read_account_authority_with,
    },
    state::tree::{read_state_value, read_state_value_with_path, StateNodeReader},
};
use anyhow::{ensure, Context, Result};
use novovm_exec::nov_payment_proof::NovPaymentVerificationGeometry;
use novovm_protocol::{
    native_economics::{reward::packet, NOV_ATOMS_PER_NOV},
    native_query::AccountId,
    private_nov::*,
    private_nov_k13,
    uca_spend::{spend_key_ref_v1, AssetSpendAuthorityV3, AssetSpendIntentV3, NATIVE_NOV_ASSET},
};
use novovm_wallet::{ExpectedNovRecipientAuthority, NovNoteViewingKeyV1, SignedNovViewingKey};

use zeroize::Zeroizing;

#[allow(clippy::too_many_arguments)]
pub(super) fn review(
    crypto: &MldsaRuntime,
    policy: &DirectNovFeePolicy,
    tree: &dyn StateNodeReader,
    pin: [u8; 32],
    root: [u8; 32],
    block_hash: [u8; 32],
    mut batch: crate::native_pipeline::execution::plan::BatchContext,
    raw: &[u8],
    payer: &MldsaKeyPair,
    view: &NovNoteViewingKeyV1,
    device: &MldsaKeyPair,
    founder: AccountId,
    founder_key: &(Vec<u8>, Zeroizing<Vec<u8>>),
    founder_view: &NovNoteViewingKeyV1,
    treasury_view: &NovNoteViewingKeyV1,
) -> Result<Option<PublicReview>> {
    let packet = packet::decode(raw)?;
    ensure!(
        packet.economic_pin == pin && packet.recovery_proofs.is_some(),
        "wrong reward source"
    );
    let [user, vault] = &packet.claims;
    let chain = user.chain_id;
    let genesis = user.genesis;
    let read = |key: &[u8]| read_state_value(tree, root, key);
    let authority = |account: &AccountId| {
        let a = Account::try_from(account.as_bytes()).map_err(anyhow::Error::msg)?;
        read_account_authority_with(chain, &genesis, &a, read)
    };
    let current = authority(&user.account)?;
    let recipient = authority(&founder)?;
    // The H1 recipient signs a fresh viewing grant. Bind its viewing seed
    // to the original founder note already recovered by the H1 fixture.
    let grant = NovViewingKeyClaimV2 {
        chain_id: chain,
        genesis,
        account: founder,
        authorization_epoch: recipient.current_spend_epoch,
        viewing_public_key: founder_view.public_key(),
        nullifier_key_commitment: founder_view
            .nullifier_key_commitment(chain, &genesis, &founder)?,
    };
    let sig = crypto.sign(
        &founder_key.0,
        &founder_key.1,
        &grant.signing_bytes()?,
        NOV_VIEWING_KEY_CONTEXT_V2,
    )?;
    let ten = std::env::var_os("NOV_TEN_EXE").is_some();
    let slots = [if ten {
        10
    } else {
        private_nov_k13::MAX_PATH_DEPTH
    }];
    let rules = note_state::PrivateNovPaymentRules::new(
        policy,
        &vault.account,
        NovPaymentVerificationGeometry {
            payer_bytes: 32,
            recipient_bytes: 32,
            input_path_depths: &slots,
            outputs: 3,
            // The offline B2 proof embeds only the note path. The independent
            // controller check reads full paths up to the tree key width.
            controller_depths: [256; 2],
        },
    )?;
    let fee = rules.verifier_fee_policy();
    let amount = NOV_ATOMS_PER_NOV;
    let charge = novovm_protocol::native_arithmetic::bounded_proportional_fee(
        amount,
        fee.rate_bps.into(),
        fee.round_up,
        fee.minimum,
        fee.maximum,
    );
    let source = note_state::private_economy::read_first_reward(
        tree,
        root,
        chain,
        genesis,
        &user.account,
        raw,
    )?;
    ensure!(
        note_state::private_economy::read_first_reward(
            tree,
            root,
            chain,
            genesis,
            &vault.account,
            raw,
        )
        .is_err(),
        "treasury accepted as reward owner"
    );
    let opening = novovm_wallet::recover_private_note(
        chain,
        &genesis,
        &user.account,
        view,
        &source.output,
        &source.recovery_ciphertext,
    )?;
    ensure!(opening.amount == 49 * amount, "wrong input");
    let change = opening
        .amount
        .checked_sub(amount)
        .and_then(|n| n.checked_sub(charge))
        .context("insufficient reward")?;
    let delivery = std::env::var_os("NOV_H3_DELIVERY").is_some();
    ensure!(!delivery || ten, "delivery requires payment proof");
    let mut inputs = Zeroizing::new(Vec::with_capacity(3 * 449));
    let mut make =
        |claim: &NovViewingKeyClaimV2, controller: &[u8], signature: &[u8], value: u128| {
            let a = authority(&claim.account)?;
            ensure!(
                a.active
                    && a.asset == NATIVE_NOV_ASSET
                    && a.management_key_ref == spend_key_ref_v1(controller)?,
                "inactive or wrong controller"
            );
            view_authority::current_view_at(tree, root, pin, claim)?;
            novovm_wallet::prepare_delivery_candidate(
                crypto,
                &ExpectedNovRecipientAuthority {
                    chain_id: chain,
                    genesis: &genesis,
                    account: &claim.account,
                    active: a.active,
                    authorization_epoch: a.current_spend_epoch,
                    management_key_ref: a.management_key_ref,
                },
                &SignedNovViewingKey {
                    claim,
                    controller_public_key: controller,
                    signature,
                },
                value,
                |instance, secret| {
                    if delivery && inputs.len() < 3 * 449 {
                        for word in instance {
                            inputs.extend(word.to_be_bytes());
                        }
                        inputs.extend(secret);
                    }
                    Ok(())
                },
            )
        };
    let mut stale = NovViewingKeyClaimV2 { ..*user };
    stale.viewing_public_key[0] ^= 1;
    assert!(view_authority::current_view_at(tree, root, pin, &stale).is_err());
    let mut wrong = pin;
    wrong[0] ^= 1;
    assert!(view_authority::current_view_at(tree, root, wrong, user).is_err());
    let out = [
        make(&grant, &founder_key.0, &sig, amount)?,
        make(user, &payer.public_key, packet.signatures[0], change)?,
        make(vault, packet.controller, packet.signatures[1], charge)?,
    ];
    ensure!(
        make(user, &device.public_key, packet.signatures[0], change).is_err(),
        "device became spend controller"
    );
    let nk = view.nullifier_key(chain, &genesis, &user.account)?;
    let public = PrivateNovPublicInputsV1 {
        chain_id: chain,
        genesis,
        anchor_height: 2,
        anchor_block_hash: block_hash,
        anchor_state_root: root,
        effect_contract: rules.effect_contract(),
        nullifiers: vec![private_nov_note_nullifier_v1(
            chain,
            &genesis,
            &source.output,
            &nk,
        )],
        outputs: out.iter().map(|n| n.output).collect(),
    };
    let intent = AssetSpendIntentV3 {
        authority: AssetSpendAuthorityV3::Controller,
        chain_id: chain,
        genesis,
        payer: user.account.as_bytes().to_vec(),
        recipient: founder.as_bytes().to_vec(),
        asset: NATIVE_NOV_ASSET,
        amount,
        max_fee: charge,
        nonce: 1,
        not_before_height: 3,
        expires_at_height: 4,
        authority_update: None,
        recipient_creation: None,
        authorization_epoch: current.current_spend_epoch,
        spend_key_ref: spend_key_ref_v1(&payer.public_key)?,
    };
    let witness = PrivateNovPaymentWitnessV1 {
        consumed: &[PrivateNovNoteWitnessV1 {
            opening: &opening,
            output: source.output,
            recovery_ciphertext: &source.recovery_ciphertext,
        }],
        input_nullifier_keys: &[&nk],
        produced: &out.each_ref().map(|n| n.witness()),
        recipient_index: 0,
        fee_outputs: &[PrivateNovFeeOutputV1 {
            index: 2,
            recipient: &vault.account,
            amount: charge,
        }],
    };
    let parent = independent::Parent {
        chain_id: chain,
        genesis,
        height: 2,
        block_hash,
        root,
        effect_contract: rules.effect_contract(),
        controller_account: user.account.as_bytes().try_into()?,
        active_controller: current
            .active
            .then_some((current.management_key_ref, current.current_spend_epoch)),
        fee,
    };
    let ephemeral = crypto.generate_keypair()?;
    let check = |p: &PrivateNovPublicInputsV1| {
        parent.review_statement::<anyhow::Error, _>(
            p,
            &intent,
            &witness,
            &ephemeral.public_key,
            Zeroizing::new,
            |r, k| read_state_value(tree, *r, k),
        )
    };
    let mut expired = intent.clone();
    expired.expires_at_height = 3;
    assert!(public
        .checked_private_signing_bytes(&expired, &witness)
        .is_err());
    let (statement, message) = check(&public)?;
    note_state::check_private_nov_parent(tree, root, &public)?;
    let paths = note_state::read_private_nov_input_paths(tree, &public, witness.consumed)?;
    let mut controller_depths = Vec::new();
    let addr = Account::try_from(user.account.as_bytes()).map_err(anyhow::Error::msg)?;
    read_account_authority_with(chain, &genesis, &addr, |key| {
        let (v, path) = read_state_value_with_path(tree, root, key)?;
        if v.is_some() {
            controller_depths.push(path.len());
        }
        Ok(v)
    })?;
    println!(
        "H3 wallet input depth={} controller depths={:?} compiled depth={}",
        paths[0].len(),
        controller_depths,
        slots[0]
    );
    // Diagnostic only. No activation, staging, or admission receipt.
    batch.business_program = note_state::payment_program_id();
    batch.receipt_codec = note_state::payment_receipt_codec();
    batch.effect_contract = rules.effect_contract();
    batch.parent_height = 2;
    batch.parent_state_root = root;
    batch.parent_block_hash = block_hash;
    batch.height = 3;
    note_state::check_private_nov_batch_parent(tree, &batch, &[&public], 4)?;
    // Even re-encrypting all three outputs cannot make the input fresh.
    let mut competing = public.clone();
    competing.outputs = vec![
        make(&grant, &founder_key.0, &sig, amount)?.output,
        make(user, &payer.public_key, packet.signatures[0], change)?.output,
        make(vault, packet.controller, packet.signatures[1], charge)?.output,
    ];
    note_state::check_private_nov_batch_parent(tree, &batch, &[&competing], 4)?;
    assert!(public.outputs.iter().all(|a| competing
        .outputs
        .iter()
        .all(|b| a.note_commitment != b.note_commitment)));
    let conflict =
        note_state::check_private_nov_batch_parent(tree, &batch, &[&public, &competing], 8)
            .unwrap_err();
    ensure!(
        conflict
            .to_string()
            .contains("duplicate private NOV state key in batch"),
        "unexpected denial: {conflict}"
    );
    let (geometry, _) = rules.wallet_parameters(&public)?;
    let full_paths = note_state::read_private_nov_spend_proof_paths(
        tree,
        &public,
        &intent,
        witness.consumed,
        geometry,
    );
    if !ten && paths[0].len() > usize::from(private_nov_k13::MAX_PATH_DEPTH) {
        let failure = full_paths.err().context("truncated proof path")?;
        ensure!(
            failure.to_string().contains("exceeds the proof profile"),
            "unexpected path rejection: {failure}"
        );
        println!("H3 BLOCKED: full path exceeds profile; no truncation");
    } else {
        let verified = full_paths?;
        assert_eq!(
            controller_depths,
            vec![
                verified.controller_length.iter().flatten().count(),
                verified.controller_page.iter().flatten().count()
            ]
        );
        if ten {
            ensure!(verified.notes[0].len() == 10, "wrong depth");
        } else {
            let seed = view.protected_seed();
            novovm_exec::nov_payment_proof::NovPaymentProofSession::check_k13_wallet_shape(
                &intent,
                ephemeral.public_key.as_slice().try_into()?,
                &witness,
                &novovm_exec::nov_payment_proof::NovWalletInputPath {
                    nullifier_seed: &seed,
                    state_path: &verified.notes[0],
                },
            )?;
        }
        println!("H3 paths fit selected profile");
    }
    let mut bad = public.clone();
    bad.nullifiers[0][0] ^= 1;
    assert!(check(&bad).is_err());
    bad = public.clone();
    bad.outputs.swap(0, 1);
    assert!(check(&bad).is_err());
    bad = public.clone();
    bad.anchor_state_root[0] ^= 1;
    assert!(check(&bad).is_err());
    let device_sig = sign(crypto, device, &message, PRIVATE_NOV_SPEND_CONTEXT_V1)?;
    ensure!(
        crypto
            .verify(
                &payer.public_key,
                &message,
                PRIVATE_NOV_SPEND_CONTEXT_V1,
                &device_sig
            )
            .is_err(),
        "device signed spend"
    );
    let authorization =
        Zeroizing::new(sign(crypto, payer, &message, PRIVATE_NOV_SPEND_CONTEXT_V1)?);
    crypto.verify(
        &payer.public_key,
        &message,
        PRIVATE_NOV_SPEND_CONTEXT_V1,
        &authorization,
    )?;
    let signature = sign(
        crypto,
        &ephemeral,
        &statement,
        if ten {
            ten::CONTEXT
        } else {
            private_nov_k13::SPEND_CONTEXT
        },
    )?;
    crypto.verify(
        &ephemeral.public_key,
        &statement,
        if ten {
            ten::CONTEXT
        } else {
            private_nov_k13::SPEND_CONTEXT
        },
        &signature,
    )?;
    let wire = if ten {
        Some(ten::prove(
            &statement,
            &public,
            &intent,
            &witness,
            &fee,
            &view.protected_seed(),
            &paths[0],
            crypto,
            &ephemeral.public_key,
            &signature,
        )?)
    } else {
        None
    };
    let bundle = if delivery {
        let frame = delivery::verify(&inputs, &public, [&grant, user, vault], &witness)?;
        Some(PublicReview {
            wire: wire.context("missing packet")?,
            frame,
        })
    } else {
        None
    };
    drop(inputs);
    // Force two rollovers with actual H2 and candidate H3 outputs. This
    // qualification index is not a substitute for the certified parent.
    let layout = segmented::Layout::new(chain, genesis, 1, 8)?;
    let mut frontier = layout.start();
    let mut old_path = frontier.append(&packet.outputs[0])?;
    let mut follower = layout.restore(&frontier.checkpoint(), frontier.anchor())?;
    let mut updates = vec![packet.outputs[1]];
    updates.extend_from_slice(&public.outputs);
    for output in &updates {
        frontier.append(output)?;
    }
    follower.refresh(&source.output, &mut old_path, &updates, frontier.anchor())?;
    layout.verify(frontier.anchor(), &source.output, &old_path)?;
    ensure!(
        follower.checkpoint() == frontier.checkpoint(),
        "index mismatch"
    );
    eprintln!("H3 segmented candidate H2+3 refresh verified");
    for (n, who, v, value) in [
        (&out[0], founder, founder_view, amount),
        (&out[1], user.account, view, change),
        (&out[2], vault.account, treasury_view, charge),
    ] {
        let restored = novovm_wallet::recover_private_note(
            chain,
            &genesis,
            &who,
            v,
            &n.output,
            &n.recovery_ciphertext,
        )?;
        ensure!(restored.amount == value, "output mismatch");
    }
    println!(
        "H3 local signed review: payment={} change={} fee={} atoms. No admission or writes.",
        amount, change, charge
    );
    Ok(bundle)
}

/// Only public bytes cross the wallet/validator boundary.
pub(super) struct PublicReview {
    wire: Vec<u8>,
    frame: Vec<u8>,
}
impl PublicReview {
    fn pins(&self) -> ([u8; 32], [u8; 32]) {
        use sha2::{Digest, Sha256};
        (
            Sha256::digest(&self.wire).into(),
            Sha256::digest(&self.frame).into(),
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn verify_at(
        &self,
        crypto: &MldsaRuntime,
        policy: &DirectNovFeePolicy,
        treasury: &AccountId,
        tree: &dyn StateNodeReader,
        head: &super::PublishedHead,
        mut ctx: crate::native_pipeline::execution::plan::BatchContext,
    ) -> Result<(([u8; 32], [u8; 32]), [u8; 32])> {
        use crate::native_pipeline::execution::plan::PlanBudget;
        ensure!(head.height == 2, "expected a finalized H2 reward parent");
        let rules = note_state::PrivateNovPaymentRules::new(
            policy,
            treasury,
            NovPaymentVerificationGeometry {
                payer_bytes: 32,
                recipient_bytes: 32,
                input_path_depths: &[10],
                outputs: 3,
                controller_depths: [256; 2],
            },
        )?;
        ctx.business_program = note_state::payment_program_id();
        ctx.receipt_codec = note_state::payment_receipt_codec();
        ctx.effect_contract = rules.effect_contract();
        ctx.parent_height = head.height;
        ctx.parent_state_root = head.state_root;
        ctx.parent_block_hash = head.block_hash;
        ctx.parent_receipt_root = head.receipt_batch_commitment;
        ctx.parent_state_version = head.state_version;
        ctx.height = 3;
        let tx = PrivateNovTransactionV1::decode(&self.wire, usize::from(u16::MAX))?;
        let p = &tx.public;
        note_state::check_private_nov_batch_parent(tree, &ctx, &[p], 4)?;
        delivery::check_order(p, &self.frame)?;
        let mut swapped = self.frame.clone();
        swapped[..2 * 49264].rotate_left(49264);
        ensure!(
            delivery::check_order(p, &swapped).is_err(),
            "accepted swapped frame"
        );
        let mut wrong = ctx;
        wrong.parent_block_hash[0] ^= 1;
        ensure!(
            note_state::check_private_nov_batch_parent(tree, &wrong, &[p], 4).is_err(),
            "wrong block"
        );
        let fee = rules.verifier_fee_policy();
        let bad_fee = PrivateNovFeePolicyV1 {
            rate_bps: fee.rate_bps ^ 1,
            ..*fee
        };
        ensure!(
            ten::verify_packet(&tx, &bad_fee, crypto).is_err(),
            "accepted changed fee"
        );
        ten::verify_packet(&tx, fee, crypto)?;
        delivery::verify_public(p, &self.frame)?;
        // Rebuild the native plan independently on each cold store. Do not
        // grant admission from a qualification proof or stage unapproved writes.
        let budget = PlanBudget {
            transactions: 1,
            transaction_bytes: self.wire.len(),
            body_bytes: self.wire.len(),
            access_keys: 4,
        };
        let (_, plan) =
            note_state::PrivateNovBatchStatePlan::new(ctx, vec![self.wire.clone()], budget)?;
        ensure!(
            plan.canonical_transaction(0)?.as_ref() == self.wire.as_slice(),
            "native plan changed payment bytes"
        );
        Ok((self.pins(), plan.commitment()))
    }
}

// Reconstruct only the complete, known H0 through H2 qualification history.
// No index leaf is published. A production anchor must enter the same
// transition as issuance and cannot be inserted into an existing signed root.
pub(super) fn preview_directory(
    tree: &dyn StateNodeReader,
    root: [u8; 32],
    chain: u64,
    genesis: [u8; 32],
    ordered: [PrivateNovOutputV1; 4],
) -> Result<[u8; 32]> {
    use crate::native_pipeline::state::tree::{
        read_state_membership_v1, stage_state_update, NodeHash, StagedStateUpdate, StateChange,
    };
    use sha2::{Digest, Sha256};
    struct Overlay<'a>(&'a dyn StateNodeReader, &'a StagedStateUpdate);
    impl StateNodeReader for Overlay<'_> {
        fn read_node(&self, hash: &NodeHash) -> Result<Option<Vec<u8>>> {
            match self.1.nodes().get(hash) {
                Some(node) => Ok(Some(node.clone())),
                None => self.0.read_node(hash),
            }
        }
    }
    let layout = segmented::Layout::new(chain, genesis, 1, 8)?;
    let mut index = layout.start();
    let mut seen = std::collections::BTreeSet::new();
    for expected in ordered {
        ensure!(
            seen.insert(expected.note_commitment),
            "duplicate indexed issuance"
        );
        let issued = note_state::private_economy::read_issued_recovery_v1(
            tree,
            root,
            chain,
            genesis,
            expected.note_commitment,
        )?;
        ensure!(
            issued.output == expected,
            "different authenticated issuance"
        );
        index.append(&issued.output)?;
    }
    let key = Sha256::new()
        .chain_update(b"NOV/H2/directory-preview/v1")
        .chain_update(chain.to_be_bytes())
        .chain_update(genesis)
        .finalize()
        .to_vec();
    ensure!(
        read_state_value(tree, root, &key)?.is_none(),
        "existing preview"
    );
    let anchor = index.anchor();
    let update = stage_state_update(
        tree,
        root,
        &[StateChange::Put {
            key: key.clone(),
            value: anchor.to_vec(),
        }],
    )?;
    let overlay = Overlay(tree, &update);
    let saved: [u8; 32] = read_state_value(&overlay, update.root(), &key)?
        .context("missing index")?
        .try_into()
        .map_err(|_| anyhow::anyhow!("wrong anchor length"))?;
    read_state_membership_v1(&overlay, update.root(), &key, &saved)?.context("index path")?;
    ensure!(
        layout.restore(&index.checkpoint(), saved)?.anchor() == anchor,
        "bad index"
    );
    let mut corrupt = index.checkpoint();
    *corrupt.last_mut().context("empty index")? ^= 1;
    ensure!(
        layout.restore(&corrupt, saved).is_err(),
        "accepted corrupt index"
    );
    ensure!(
        read_state_value(tree, root, &key)?.is_none(),
        "changed certified tree"
    );
    Ok(update.root())
}
