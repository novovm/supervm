use super::*;
use crate::native_pipeline::service::config::{
    phone_recovery_genesis_protocol_commitment, test_asset_genesis::approve_manifest,
    uca_genesis::tests::manifest, GenesisAllocation,
};
use anyhow::Context;
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_exec::{
    pq_signature::MldsaKeyPair, uca_registration::registration_identity_from_key_ref,
    AoemExecOpenOptions,
};
use novovm_protocol::{
    native_economics::{ENROLLMENT_RECEIVING_CONTEXT, INITIAL_SUPPLY_ATOMS},
    native_query::UcaIdentityIdV1,
    uca_enrollment::{
        SignedUcaFirstEnrollmentV1, UcaFirstEnrollmentIntentV1, FIRST_ENROLLMENT_DEVICE_CONTEXT,
        FIRST_ENROLLMENT_ROOT_CONTEXT,
    },
    uca_registration::UcaRegistrationIntentV1,
};
use novovm_wallet::{
    prepare_private_note, recover_private_note, ExpectedNovRecipientAuthority, NovNoteViewingKeyV1,
    SignedNovViewingKey,
};

#[test]
#[ignore = "isolated ML-DSA and Wallet SDK, no deployment"]
fn genesis3_signed_pair_and_founder() -> Result<()> {
    signed_pair(false, false)
}

#[cfg(feature = "genesis-pair-qualification")]
#[test]
#[ignore = "requires a pinned AOEM zero-input pair qualification DLL and ML-DSA runtime"]
fn genesis3_public_pair_proof() -> Result<()> {
    ensure!(
        novovm_protocol::private_nov_k13::UCA32,
        "32-byte asset account identifiers required"
    );
    signed_pair(true, false)
}

#[cfg(feature = "genesis-pair-qualification")]
#[test]
#[ignore = "requires pinned H0 DLL and ML-DSA runtime"]
fn genesis3_whole_nov_two_payments() -> Result<()> {
    signed_pair(true, true)
}

fn signed_pair(prove_pair: bool, whole_nov: bool) -> Result<()> {
    let lib = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").unwrap();
    let runtime = AoemExecFacade::open(std::path::Path::new(&lib), AoemExecOpenOptions::default())?;
    let s = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let sign = |k: &MldsaKeyPair, m: &[u8], c: &[u8]| -> Result<Vec<u8>> {
        Ok(s.sign(&k.public_key, &k.expanded_secret_key, m, c)?)
    };
    let root = s.generate_keypair()?;
    let wallet = s.generate_keypair()?;
    let treasury = s.generate_keypair()?;
    let device = s.generate_keypair()?;
    let mut m = manifest();
    let chain = m.genesis.chain_id;
    let identity = |k: &MldsaKeyPair| {
        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &k.public_key)
    };
    let name = registration_identity_from_key_ref(&identity(&root));
    m.genesis.protocol_commitment = phone_recovery_genesis_protocol_commitment();
    m.genesis.validators[0].transport_public_key = device.public_key.clone();
    m.identities.truncate(1);
    m.identities[0].founder_transport_public_key = Some(device.public_key.clone());
    m.identities[0].identity_public_key = root.public_key.clone();
    m.identities[0].uca_id = name.clone();
    m.accounts.truncate(1);
    m.accounts[0].uca_id = name;
    m.accounts[0].management_public_key = wallet.public_key.clone();
    m.accounts[0].asset_account = vec![1; 32];
    m.accounts[0].grants.clear();
    m.accounts[0].recovery_public_key = None;
    m.genesis.allocations = ["01", "02"]
        .map(|v| GenesisAllocation {
            account_hex: v.repeat(32),
            amount: GENESIS_ALLOCATION_ATOMS.to_string(),
        })
        .to_vec();
    let approvals = approve_manifest(
        &runtime,
        &m,
        &[
            (&root.public_key, &root.expanded_secret_key),
            (&wallet.public_key, &wallet.expanded_secret_key),
        ],
    )?;
    let pin = m.signing_domain()?;
    let owners = [AccountId::Bytes32([1; 32]), AccountId::Bytes32([2; 32])];
    let views = [
        NovNoteViewingKeyV1::generate()?,
        NovNoteViewingKeyV1::generate()?,
    ];
    let viewing_claim = |i: usize| -> Result<NovViewingKeyClaimV2> {
        let account = owners[i];
        Ok(NovViewingKeyClaimV2 {
            chain_id: chain,
            genesis: pin,
            account,
            authorization_epoch: 1,
            viewing_public_key: views[i].public_key(),
            nullifier_key_commitment: views[i].nullifier_key_commitment(chain, &pin, &account)?,
        })
    };
    let prepare = |i: usize, k: &MldsaKeyPair, amount: u128| {
        let account = owners[i];
        let claim = viewing_claim(i)?;
        let sig = sign(k, &claim.signing_bytes()?, NOV_VIEWING_KEY_CONTEXT_V2)?;
        prepare_private_note(
            &s,
            &ExpectedNovRecipientAuthority {
                chain_id: chain,
                genesis: &pin,
                account: &account,
                active: true,
                authorization_epoch: 1,
                management_key_ref: spend_key_ref_v1(&k.public_key)?,
            },
            &SignedNovViewingKey {
                claim: &claim,
                controller_public_key: &k.public_key,
                signature: &sig,
            },
            amount,
        )
    };
    // Provision once before H0. H2 only receives this public credential.
    let treasury_claim = viewing_claim(1)?;
    let treasury_ref = spend_key_ref_v1(&treasury.public_key)?;
    let treasury_public = treasury.public_key.clone();
    let treasury_signature = sign(
        &treasury,
        &treasury_claim.signing_bytes()?,
        NOV_VIEWING_KEY_CONTEXT_V2,
    )?;
    let notes = [
        prepare(0, &wallet, GENESIS_ALLOCATION_ATOMS)?,
        prepare(1, &treasury, GENESIS_ALLOCATION_ATOMS)?,
    ];
    let delivery = |i: usize,
                    claim: &NovViewingKeyClaimV2,
                    output: &novovm_wallet::PrivateNovOutputV1,
                    ciphertext: &[u8]| {
        let controller = [&wallet, &treasury][i];
        let signature = sign(
            controller,
            &claim.signing_bytes()?,
            NOV_VIEWING_KEY_CONTEXT_V2,
        )?;
        novovm_wallet::recover_authorized_private_note(
            &s,
            &ExpectedNovRecipientAuthority {
                chain_id: chain,
                genesis: &pin,
                account: &owners[i],
                active: true,
                authorization_epoch: 1,
                management_key_ref: spend_key_ref_v1(&controller.public_key)?,
            },
            &SignedNovViewingKey {
                claim,
                controller_public_key: &controller.public_key,
                signature: &signature,
            },
            &views[i],
            output,
            ciphertext,
        )
    };
    for (i, note) in notes.iter().enumerate() {
        let check = |claim: &NovViewingKeyClaimV2| {
            delivery(i, claim, &note.output, &note.recovery_ciphertext)
        };
        check(&viewing_claim(i)?)?;
        let mut wrong = viewing_claim(i)?;
        wrong.viewing_public_key = views[1 - i].public_key();
        assert!(check(&wrong).is_err());
        let mut wrong = viewing_claim(i)?;
        wrong.nullifier_key_commitment = viewing_claim(1 - i)?.nullifier_key_commitment;
        assert!(check(&wrong).is_err());
        let mut wrong = viewing_claim(i)?;
        wrong.genesis[0] ^= 1;
        assert!(check(&wrong).is_err());
        // Even a matching commitment to a corrupt AEAD tag must not pass recovery.
        let mut corrupt = note.recovery_ciphertext.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        let rebound = note.opening().output(chain, &pin, &corrupt)?;
        assert!(delivery(i, &viewing_claim(i)?, &rebound, &corrupt).is_err());
    }
    let open = |i: usize| {
        LocallyOpenedIssue::check(
            chain,
            pin,
            IssueOutput {
                output: notes[i].output,
                recovery_ciphertext: notes[i].recovery_ciphertext.clone(),
            },
            notes[i].opening(),
        )
    };
    let grant = GenesisView {
        account: [2; 32],
        controller: treasury_public.clone(),
        viewing_public: treasury_claim.viewing_public_key,
        nullifier_commitment: treasury_claim.nullifier_key_commitment,
        signature: treasury_signature.clone(),
    };
    let founder_claim = viewing_claim(0)?;
    let founder_grant = GenesisView {
        account: [1; 32],
        controller: wallet.public_key.clone(),
        viewing_public: founder_claim.viewing_public_key,
        nullifier_commitment: founder_claim.nullifier_key_commitment,
        signature: sign(
            &wallet,
            &founder_claim.signing_bytes()?,
            NOV_VIEWING_KEY_CONTEXT_V2,
        )?,
    };
    let mut forged_grant = grant.clone();
    forged_grant.signature[0] ^= 1;
    assert!(AllocationReview::start(
        &m,
        2,
        &runtime,
        pin,
        &approvals,
        [open(0)?, open(1)?],
        &forged_grant,
        &founder_grant
    )
    .is_err());
    let start = || {
        AllocationReview::start(
            &m,
            2,
            &runtime,
            pin,
            &approvals,
            [open(0)?, open(1)?],
            &grant,
            &founder_grant,
        )
    };
    let (mut a, mut p) = start()?;
    let (mut b, q) = start()?;
    let verified = grant.verify(&a.domain, &a.founder_controller, &runtime, &founder_grant)?;
    let mut tampered = founder_grant.clone();
    tampered.signature[0] ^= 1;
    assert!(grant
        .verify(&a.domain, &a.founder_controller, &runtime, &tampered)
        .is_err());
    assert!(grant
        .verify(&a.domain, &a.founder_controller, &runtime, &grant)
        .is_err());
    assert_eq!(
        (p.proposed_root, p.statement),
        (q.proposed_root, q.statement)
    );
    let expected = notes.each_ref().map(|n| n.output);
    #[cfg(not(feature = "genesis-pair-qualification"))]
    assert!(!prove_pair);
    #[cfg(feature = "genesis-pair-qualification")]
    if prove_pair {
        use sha2::{Digest, Sha256};
        // The DLL can keep native worker threads alive between H0 and H2.
        // Retain its mapping, as in uca_startup_tests. Still check the pin on each load.
        static KEEP_ALIVE: std::sync::OnceLock<aoem_bindings::genesis_pair::Qualification> =
            std::sync::OnceLock::new();
        let library = aoem_bindings::genesis_pair::Qualification::load()?;
        if KEEP_ALIVE.get().is_none() {
            let _ = KEEP_ALIVE.set(aoem_bindings::genesis_pair::Qualification::load()?);
        }
        let mut public = Vec::with_capacity(603);
        public.extend(chain.to_be_bytes());
        public.extend(pin);
        public.push(NATIVE_NOV_ASSET);
        public.extend(INITIAL_SUPPLY_ATOMS.to_be_bytes());
        public.extend(q.proposed_root);
        public.extend(q.statement);
        let mut private = zeroize::Zeroizing::new([0u8; 256]);
        for i in 0..2 {
            let claim = viewing_claim(i)?;
            let grant = claim.signing_bytes()?;
            public.extend([a.domain.founder_binding, a.domain.treasury_binding][i]);
            public.extend(Sha256::digest(&grant));
            public.extend(expected[i].note_commitment);
            public.extend(&notes[i].recovery_ciphertext);
            public.extend(claim.authorization_epoch.to_be_bytes());
            // Recover from the real wallet ciphertext before preparing witness.
            let recovered = delivery(i, &claim, &expected[i], &notes[i].recovery_ciphertext)?;
            let part = &mut private[i * 128..(i + 1) * 128];
            part[..32].copy_from_slice(owners[i].as_bytes());
            part[32..64].copy_from_slice(&claim.viewing_public_key);
            part[64..96].copy_from_slice(&recovered.nullifier_key_commitment);
            part[96..].copy_from_slice(&recovered.blinding);
        }
        let public: &[u8; 603] = public.as_slice().try_into()?;
        let mut proof = [0u8; 27968];
        ensure!(
            library.prove(public, &private, &mut proof)?,
            "H0 proving failed"
        );
        drop(private);
        verify_initial_root(
            &b.domain,
            &b.founder_controller,
            h1::approval(&b.domain, &b.founder, &b.device)?,
            &verified,
            &q,
            &b.nodes,
            &expected,
        )?;
        let pins = [0, 1].map(|i| {
            let grant = viewing_claim(i)?;
            Ok::<_, anyhow::Error>((
                NodeHash::from(Sha256::digest(grant.signing_bytes()?)),
                grant.authorization_epoch,
            ))
        });
        let [founder, vault] = pins;
        let pins = [founder?, vault?];
        let verify = |bytes: &[u8; 603], proof: &[u8; 27968], grants| {
            public_pair::verify_binding(
                &library,
                &b.domain,
                &b.founder_controller,
                h1::approval(&b.domain, &b.founder, &b.device)?,
                &verified,
                grants,
                bytes,
                proof,
            )
        };
        assert_eq!(verify(public, &proof, pins)?, q.proposed_root);
        assert!(verify(public, &proof, [pins[1], pins[0]]).is_err());
        let mut stale = pins;
        stale[1].1 += 1;
        assert!(verify(public, &proof, stale).is_err());
        for index in [0, 8, 40, 41, 57, 89, 121, 153, 185, 223, 361, 426, 520, 602] {
            let mut bad = *public;
            bad[index] ^= 1;
            assert!(verify(&bad, &proof, pins).is_err());
        }
        eprintln!(
            "H0 binding only: public_sha256={:X} proof_sha256={:X}",
            Sha256::digest(public),
            Sha256::digest(proof)
        );
        // Opt-in public qualification vector. No key, claim body or opening.
        if let Some(path) = std::env::var_os("NOV_H0_PUBLIC_OUT") {
            use std::io::Write;
            let mut out = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)?;
            out.write_all(public)?;
            out.write_all(&proof)?;
            out.sync_all()?;
        }
        let mut wrong = *public;
        wrong[57] ^= 1;
        assert!(!library.verify(&wrong, &proof)?);
        proof[0] ^= 1;
        assert!(verify(public, &proof, pins).is_err());
    }
    let mut wrong = expected;
    wrong[0].note_commitment[0] ^= 1;
    let approval = h1::approval(&a.domain, &a.founder, &a.device)?;
    let mut tampered = approval;
    tampered[0] ^= 1;
    assert!(verify_initial_root(
        &a.domain,
        &a.founder_controller,
        tampered,
        &verified,
        &p,
        &a.nodes,
        &expected
    )
    .is_err());
    assert!(verify_initial_root(
        &a.domain,
        &a.founder_controller,
        approval,
        &verified,
        &p,
        &a.nodes,
        &wrong
    )
    .is_err());
    let mut wrong_asset = a.founder_controller.clone();
    wrong_asset.asset ^= 1;
    assert!(verify_initial_root(
        &a.domain,
        &wrong_asset,
        approval,
        &verified,
        &p,
        &a.nodes,
        &expected
    )
    .is_err());
    p.statement[0] ^= 1;
    assert!(verify_initial_root(
        &a.domain,
        &a.founder_controller,
        approval,
        &verified,
        &p,
        &a.nodes,
        &expected
    )
    .is_err());
    assert!(AllocationReview::start(
        &m,
        2,
        &runtime,
        [9; 32],
        &approvals,
        [open(0)?, open(1)?],
        &grant,
        &founder_grant
    )
    .is_err());
    assert!(AllocationReview::start(
        &m,
        2,
        &runtime,
        pin,
        &approvals,
        [open(0)?, open(0)?],
        &grant,
        &founder_grant
    )
    .is_err());
    let sign_enrollment = |r: &MldsaKeyPair,
                           d: &MldsaKeyPair,
                           asset: &MldsaKeyPair,
                           founder: bool|
     -> Result<Vec<u8>> {
        let key = identity(r);
        let id = UcaIdentityIdV1::new(&registration_identity_from_key_ref(&key))
            .map_err(anyhow::Error::msg)?;
        let mut first = SignedUcaFirstEnrollmentV1 {
            intent: UcaFirstEnrollmentIntentV1 {
                registration: UcaRegistrationIntentV1 {
                    chain_id: chain,
                    genesis: pin,
                    identity: id.clone(),
                    primary_key_ref: key.as_slice().try_into()?,
                    valid_from_height: if founder { 1 } else { 2 },
                    valid_until_height: if founder { 2 } else { 4 },
                },
                device_scope: if !founder {
                    ApplicationGrantSelectorV1::novochat_self_device(chain, pin, id, &d.public_key)
                } else {
                    ApplicationGrantSelectorV1::novonet_self_device(chain, pin, id, &d.public_key)
                },
                expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
            },
            root_public_key: r.public_key.clone(),
            device_public_key: d.public_key.clone(),
            root_signature: vec![],
            device_signature: vec![],
        };
        let binding = SignedEconomicEnrollmentV1::binding(
            &first,
            &asset.public_key,
            founder.then_some(owners[0]),
        )?;
        let msg = SignedEconomicEnrollmentV1::registration_signing_bytes(&binding, owners[1])?;
        first.root_signature = sign(r, &msg, FIRST_ENROLLMENT_ROOT_CONTEXT)?;
        first.device_signature = sign(d, &msg, FIRST_ENROLLMENT_DEVICE_CONTEXT)?;
        Ok(SignedEconomicEnrollmentV1 {
            first_enrollment: first.encode()?,
            treasury_account: owners[1],
            founder_asset_account: founder.then_some(owners[0]),
            receiving_public_key: asset.public_key.clone(),
            receiving_signature: sign(
                asset,
                &binding.signing_bytes()?,
                ENROLLMENT_RECEIVING_CONTEXT,
            )?,
            sponsor: None,
        }
        .encode()?)
    };
    let enroll = |r: &MldsaKeyPair, d: &MldsaKeyPair| sign_enrollment(r, d, &wallet, true);
    let h0 = a.root;
    let raw = enroll(&root, &device)?;
    let execute_h1 = |nodes: &Nodes, parent: NodeHash, command: &[u8]| -> Result<NodeHash> {
        use crate::native_pipeline::{
            business::uca_registration::{self as uca, origin_batch::OriginPlan},
            execution::plan::{BatchContext, PlanBudget},
            pipeline::test_fee_policy,
            state::frontier::CaptureStep,
        };
        let policy = test_fee_policy();
        let context = BatchContext {
            chain_id: chain,
            genesis_config_commitment: pin,
            protocol_commitment: phone_recovery_genesis_protocol_commitment(),
            business_program: uca::phone_recovery_program_id(),
            semantic_version: uca::PHONE_RECOVERY_SEMANTIC_VERSION,
            effect_contract: uca::phone_recovery_effect_contract(&policy)?,
            parent_block_hash: [0; 32],
            parent_height: 0,
            parent_state_root: parent,
            parent_receipt_root: empty_root(),
            parent_state_version: 0,
            receipt_codec: uca::founder_enrollment_receipt_codec(),
            height: 1,
            slot: 1,
            timestamp_unix_ms: 124,
        };
        let keys = uca::origin_batch::FOUNDER_ENROLLMENT_ROW_KEYS;
        let plan = OriginPlan::prepare(
            vec![command.to_vec()],
            context,
            &policy,
            PlanBudget {
                transactions: 1,
                transaction_bytes: command.len(),
                body_bytes: command.len(),
                access_keys: keys,
            },
            &runtime,
            None,
        )?;
        let (mut capture, rows) = plan.begin_capture(CaptureBudget {
            keys,
            nodes: nodes.0.len(),
            bytes: nodes.0.values().map(Vec::len).sum(),
        })?;
        loop {
            match capture.advance(keys)? {
                CaptureStep::Complete => break,
                CaptureStep::More => (),
                CaptureStep::NeedRead => {
                    let wanted = capture
                        .next_request()?
                        .context("missing H1 capture reads")?;
                    capture.accept(
                        wanted
                            .iter()
                            .map(|key| nodes.read_node(key))
                            .collect::<Result<_>>()?,
                    )?;
                }
            }
        }
        let (effects, receipts) = rows.finish(capture.finish()?).execute()?.parts();
        ensure!(receipts.len() == 1, "wrong H1 receipt count");
        Ok(effects.update().root())
    };
    let executed_root = execute_h1(&a.nodes, h0, &raw)?;
    for bad in [enroll(&root, &treasury)?, enroll(&treasury, &device)?] {
        assert!(execute_h1(&a.nodes, h0, &bad).is_err());
        assert!(a
            .review_enrollment(&runtime, h0, 1, 124, &bad, None)
            .is_err());
        assert_eq!(a.root, h0);
    }
    let h = a.review_enrollment(&runtime, h0, 1, 124, &raw, None)?;
    assert_eq!(executed_root, h.proposed_root);
    {
        use crate::native_pipeline::business::{
            uca_registration::paid_enrollment::{read_current_credential, receiving_key_index},
            uca_spend_state::account_record_changes,
        };
        use novovm_protocol::{
            native_economics::{FOUNDER_RECEIVING_POSITION, FOUNDER_UCA_ORIGIN},
            uca_number::ProofPositionV2,
            uca_receiving_number::UcaReceivingNumberV2,
        };
        let number = UcaReceivingNumberV2::for_enrollment(FOUNDER_UCA_ORIGIN).to_string();
        let position = number.parse::<UcaReceivingNumberV2>()?.receiving();
        assert_eq!(position, FOUNDER_RECEIVING_POSITION);
        let (record, pk) = read_current_credential(chain, &pin, position, |k| a.candidate_read(k))?;
        assert_eq!(record.account, owners[0]);
        assert_eq!(pk, wallet.public_key);
        assert_eq!(record.enrollment_hash, NodeHash::from(Sha256::digest(&raw)));
        assert!(read_current_credential(
            chain,
            &pin,
            ProofPositionV2::identity(FOUNDER_UCA_ORIGIN),
            |k| a.candidate_read(k)
        )
        .is_err());
        let reverse = receiving_key_index(chain, &pin, &record.key_ref);
        assert!(read_current_credential(chain, &pin, position, |k| {
            if k == reverse {
                Ok(None)
            } else {
                a.candidate_read(k)
            }
        })
        .is_err());
        let mut rotated = a.founder_controller.clone();
        rotated.current_spend_epoch += 1;
        rotated.management_key_ref = spend_key_ref_v1(&treasury.public_key)?;
        let delta = account_record_changes(chain, &pin, &rotated)?;
        let stale = crate::native_pipeline::state::tree::stage_state_update(
            &a.nodes,
            executed_root,
            &delta,
        )?;
        let mut updated = Nodes(a.nodes.0.clone());
        updated.0.extend(stale.nodes().clone());
        assert!(
            read_current_credential(chain, &pin, position, |k| read_state_value(
                &updated,
                stale.root(),
                k
            ))
            .is_err()
        );
    }

    assert!(execute_h1(&a.nodes, executed_root, &raw).is_err());
    assert_eq!(
        (h.issued_atoms, h.identity_fees_atoms, h.recovery_count()),
        (INITIAL_SUPPLY_ATOMS, 0, 0)
    );
    assert_eq!(
        h.proposed_root,
        b.review_enrollment(&runtime, h0, 1, 124, &raw, None)?
            .proposed_root
    );
    assert!(a
        .review_enrollment(&runtime, a.root, 1, 124, &raw, None)
        .is_err());
    // Check the complete reward transition on the second verified prefix.
    // No note opening or private key leaves the holder.
    let (reward_keys, reward_user, reward_device, reward_request, reward_notes, reward_view) = {
        use crate::native_pipeline::business::{
            uca_identity::IdentityAccessV1,
            uca_number::{identity_origin_key, origin_identity_key},
        };
        use novovm_protocol::{
            native_economics::{enrollment_amounts, EnrollmentFeeSource},
            uca_number::UcaOriginV1,
        };
        let user = s.generate_keypair()?;
        let phone = s.generate_keypair()?;
        let asset = s.generate_keypair()?;
        let request = sign_enrollment(&user, &phone, &asset, false)?;
        let command = SignedEconomicEnrollmentV1::decode(&request)?;
        let (first, binding) = command.check_shape()?;
        let account = binding.receiving_account()?;
        let who = first.intent.registration.identity.as_str();
        let view = NovNoteViewingKeyV1::generate()?;
        let claim = NovViewingKeyClaimV2 {
            chain_id: chain,
            genesis: pin,
            account,
            authorization_epoch: 1,
            viewing_public_key: view.public_key(),
            nullifier_key_commitment: view.nullifier_key_commitment(chain, &pin, &account)?,
        };
        let signature = sign(&asset, &claim.signing_bytes()?, NOV_VIEWING_KEY_CONTEXT_V2)?;
        let cost = enrollment_amounts(0, EnrollmentFeeSource::Reward)?;
        use novovm_protocol::native_economics::reward::{Delivery, RewardContext};
        use novovm_wallet::enrollment_reward::PreparedEnrollmentReward;
        let origin = UcaOriginV1 {
            height: 2,
            index: 3,
        };
        #[cfg(feature = "genesis-pair-qualification")]
        let mut public_preview = None;
        #[cfg(feature = "genesis-pair-qualification")]
        let original_h1 = b.root;
        #[cfg(feature = "genesis-pair-qualification")]
        let treasury_prefix = |review: &mut AllocationReview, epoch, active| -> Result<NodeHash> {
            use crate::native_pipeline::business::uca_spend_state::account_record_changes;
            let authority = AssetAccountAuthorityV2 {
                account: owners[1].as_bytes().to_vec(),
                asset: NATIVE_NOV_ASSET,
                active,
                current_spend_epoch: epoch,
                management_key_ref: treasury_ref,
                recovery_key_ref: None,
            };
            let changes = account_record_changes(chain, &pin, &authority)?;
            let update = crate::native_pipeline::state::tree::stage_state_update(
                &review.nodes,
                original_h1,
                &changes,
            )?;
            review.nodes.0.extend(update.nodes().clone());
            Ok(update.root())
        };
        let previous = b.root;
        let ctx = RewardContext {
            chain,
            genesis: pin,
            position: origin,
            parent: previous,
            prior_count: 0,
            treasury: owners[1],
        };
        #[cfg(feature = "genesis-pair-qualification")]
        let mut ctx = ctx;
        let user_authority = ExpectedNovRecipientAuthority {
            chain_id: chain,
            genesis: &pin,
            account: &account,
            active: true,
            authorization_epoch: 1,
            management_key_ref: binding.receiving_key_ref,
        };
        let vault_authority = ExpectedNovRecipientAuthority {
            chain_id: chain,
            genesis: &pin,
            account: &owners[1],
            active: true,
            authorization_epoch: 1,
            management_key_ref: treasury_ref,
        };
        let applicant = SignedNovViewingKey {
            claim: &claim,
            controller_public_key: &asset.public_key,
            signature: &signature,
        };
        let vault = SignedNovViewingKey {
            claim: &treasury_claim,
            controller_public_key: &treasury_public,
            signature: &treasury_signature,
        };
        let build = |authority: &ExpectedNovRecipientAuthority<'_>,
                     cert: &SignedNovViewingKey<'_>| {
            PreparedEnrollmentReward::prepare(
                &s,
                &ctx,
                &request,
                [(&user_authority, &applicant), (authority, cert)],
            )
        };
        let mut invalid = treasury_signature.clone();
        invalid[0] ^= 1;
        assert!(build(
            &vault_authority,
            &SignedNovViewingKey {
                signature: &invalid,
                ..vault
            }
        )
        .is_err());
        assert!(build(&vault_authority, &applicant).is_err());
        assert!(build(
            &ExpectedNovRecipientAuthority {
                active: false,
                ..vault_authority
            },
            &vault
        )
        .is_err());
        assert!(build(
            &ExpectedNovRecipientAuthority {
                authorization_epoch: 2,
                ..vault_authority
            },
            &vault
        )
        .is_err());
        let prepared = build(&vault_authority, &vault)?;
        #[cfg(feature = "genesis-pair-qualification")]
        let generated = if prove_pair {
            let mut proof = [0u8; 27968];
            let start = std::time::Instant::now();
            prepared.with_local_witness(|public, epoch, secret| -> Result<()> {
                ensure!(
                    aoem_bindings::genesis_pair::Qualification::load()?
                        .prove_reward(public, epoch, secret, &mut proof)?,
                    "H2 proving failed"
                );
                Ok(())
            })?;
            Some((proof, start.elapsed()))
        } else {
            None
        };
        let [recipient, fee] = prepared.into_notes();
        let checked_pair = |payment: &novovm_wallet::PreparedPrivateNote,
                            fee_note: &novovm_wallet::PreparedPrivateNote|
         -> Result<_> {
            let check = |n: &novovm_wallet::PreparedPrivateNote| {
                LocallyOpenedIssue::check(
                    chain,
                    pin,
                    IssueOutput {
                        output: n.output,
                        recovery_ciphertext: n.recovery_ciphertext.clone(),
                    },
                    n.opening(),
                )
            };
            Ok([check(payment)?, check(fee_note)?])
        };
        {
            let slots = || {
                [
                    Delivery {
                        claim: &claim,
                        output: &recipient.output,
                        ciphertext: &recipient.recovery_ciphertext,
                    },
                    Delivery {
                        claim: &treasury_claim,
                        output: &fee.output,
                        ciphertext: &fee.recovery_ciphertext,
                    },
                ]
            };
            let statement = ctx.statement(&request, slots())?;
            assert_eq!(statement.public_inputs().len(), 647);
            #[cfg(feature = "genesis-pair-qualification")]
            if prove_pair {
                use aoem_bindings::genesis_pair::Qualification;
                let suite: [u8; 32] = Sha256::digest(b"NOV-H2-pair-v1/qualification/k13").into();
                let epoch = treasury_claim.authorization_epoch;
                let public: &[u8; 647] = statement.public_inputs().try_into()?;
                let (proof, elapsed) = generated.context("missing sender proof")?;
                let wire = statement.frame(suite, &proof)?;
                let rebuilt = ctx.statement(&request, slots())?;
                let width = proof.len() as u32;
                let decoded: &[u8; 27968] =
                    rebuilt.unverified_proof(&wire, suite, width)?.try_into()?;
                let independent = Qualification::load()?;
                let start = std::time::Instant::now();
                ensure!(
                    independent.verify_reward(
                        rebuilt.public_inputs().try_into()?,
                        epoch,
                        decoded
                    )?,
                    "H2 verification failed"
                );
                println!(
                    "H2 pair prove={elapsed:?} verify={:?} bytes={} frame={} proof_sha256={:X}",
                    start.elapsed(),
                    decoded.len(),
                    wire.len(),
                    Sha256::digest(decoded)
                );
                if let Some(path) = std::env::var_os("NOV_H2_PUBLIC_OUT") {
                    use std::io::Write;
                    let mut out = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(path)?;
                    out.write_all(&wire)?;
                    out.sync_all()?;
                    println!(
                        "H2 statement_sha256={:X} treasury_epoch={epoch}",
                        Sha256::digest(rebuilt.public_inputs())
                    );
                }
                let evidence = || public_pair::RewardBinding {
                    verifier: &independent,
                    claims: [&claim, &treasury_claim],
                    signatures: [&signature, &treasury_signature],
                    treasury_controller: &treasury_public,
                    outputs: [&recipient, &fee].map(|note| IssueOutput {
                        output: note.output,
                        recovery_ciphertext: note.recovery_ciphertext.clone(),
                    }),
                    frame: &wire,
                };
                let new_view = NovNoteViewingKeyV1::generate()?;
                let new_claim = NovViewingKeyClaimV2 {
                    viewing_public_key: new_view.public_key(),
                    nullifier_key_commitment: new_view
                        .nullifier_key_commitment(chain, &pin, &owners[1])?,
                    ..treasury_claim
                };
                let new_sig = sign(
                    &treasury,
                    &new_claim.signing_bytes()?,
                    NOV_VIEWING_KEY_CONTEXT_V2,
                )?;
                let rotation = sign(
                    &treasury,
                    &view_authority::rotation_intent(previous, verified.digest, 2, &new_claim)?,
                    view_authority::ROTATE,
                )?;
                assert!(b
                    .rotate_view(
                        &runtime,
                        previous,
                        &new_claim,
                        &treasury_public,
                        &new_sig,
                        &new_sig
                    )
                    .is_err());
                assert_eq!(b.root, previous);
                let changed = b.rotate_view(
                    &runtime,
                    previous,
                    &new_claim,
                    &treasury_public,
                    &new_sig,
                    &rotation,
                )?;
                assert_ne!(changed, previous);
                view_authority::require_current(&b, &new_claim)?;
                assert!(view_authority::require_current(&b, &treasury_claim).is_err());
                assert!(b
                    .rotate_view(
                        &runtime,
                        previous,
                        &new_claim,
                        &treasury_public,
                        &new_sig,
                        &rotation
                    )
                    .is_err());
                let stale = b
                    .preview_reward_binding(&runtime, changed, origin, 125, &request, evidence())
                    .err()
                    .context("old view accepted")?;
                assert!(stale.to_string().contains("superseded viewing credential"));
                let pin = b.domain.economic_domain()?;
                assert!(
                    view_authority::current_view_at(&b.nodes, changed, pin, &treasury_claim)
                        .is_err()
                );
                assert_eq!(
                    view_authority::current_view_at(&b.nodes, changed, pin, &new_claim)?.0,
                    2
                );
                assert_eq!(
                    view_authority::current_view_at(&b.nodes, previous, pin, &treasury_claim)?.0,
                    1
                );
                b.root = previous;
                view_authority::require_current(&b, &treasury_claim)?;
                for root in [
                    treasury_prefix(&mut b, 2, true)?,
                    treasury_prefix(&mut b, 1, false)?,
                ] {
                    b.root = root;
                    let before = b.nodes.0.len();
                    let err = b
                        .preview_reward_binding(&runtime, root, origin, 125, &request, evidence())
                        .err()
                        .context("invalid authority accepted")?;
                    {
                        assert!(err.to_string().contains("stale treasury"));
                    }
                    assert_eq!((b.root, b.nodes.0.len()), (root, before));
                }
                b.root = previous;
                let before = b.nodes.0.len();
                let mut damaged = wire.clone();
                damaged[783] ^= 1;
                for bad in [
                    public_pair::RewardBinding {
                        signatures: [&signature, &invalid],
                        ..evidence()
                    },
                    public_pair::RewardBinding {
                        signatures: [&invalid, &treasury_signature],
                        ..evidence()
                    },
                    public_pair::RewardBinding {
                        treasury_controller: &asset.public_key,
                        ..evidence()
                    },
                    public_pair::RewardBinding {
                        frame: &damaged,
                        ..evidence()
                    },
                ] {
                    assert!(b
                        .preview_reward_binding(&runtime, previous, origin, 125, &request, bad)
                        .is_err());
                    assert_eq!((b.root, b.nodes.0.len()), (previous, before));
                }
                use novovm_protocol::native_economics::reward::packet;
                let packet = packet::encode(
                    b.domain.economic_domain()?,
                    &request,
                    &wire,
                    [&claim, &treasury_claim],
                    [&signature, &treasury_signature],
                    &treasury_public,
                )?;
                let decoded_packet = packet::decode(&packet)?;
                let instances = decoded_packet.recovery_instances(0)?;
                assert_eq!(instances[0][4], 49_000_000_000);
                assert_eq!(instances[1][4], 1_000_000_000);
                assert!(decoded_packet.recovery_instances(1).is_err());
                let mut swapped = packet::decode(&packet)?;
                swapped.outputs.swap(0, 1);
                assert!(swapped.recovery_instances(0).is_err());
                let mut wrong_key = packet::decode(&packet)?;
                wrong_key.claims[1].viewing_public_key[0] ^= 1;
                assert!(wrong_key.recovery_instances(0).is_err());
                assert_eq!(decoded_packet.request, request);
                assert_eq!(decoded_packet.outputs, [recipient.output, fee.output]);
                novovm_protocol::uca_enrollment::decode_registration_intake(&packet)?;
                for offset in [
                    0,
                    6,
                    86,
                    106,
                    235,
                    404,
                    653,
                    688,
                    689,
                    wire.len() + 14,
                    wire.len() + 79,
                    packet.len() - request.len() - 1,
                    packet.len() - 1,
                ] {
                    let mut corrupt = packet.clone();
                    corrupt[offset] ^= 1;
                    assert!(b
                        .preview_reward_packet(
                            &runtime,
                            &independent,
                            previous,
                            origin,
                            125,
                            &corrupt
                        )
                        .is_err());
                }
                assert!(packet::decode(&packet[..packet.len() - 1]).is_err());
                assert!(packet::decode(&[packet.as_slice(), &[0]].concat()).is_err());
                public_preview = Some(b.preview_reward_packet(
                    &runtime,
                    &independent,
                    previous,
                    origin,
                    125,
                    &packet,
                )?);
                assert_eq!((b.root, b.nodes.0.len()), (previous, before));
                let mut forged = *decoded;
                forged[100] ^= 1;
                assert!(!independent.verify_reward(public, epoch, &forged)?);
                for offset in [48, 68, 80, 148, 149, 196, 229, 263, 398, 445] {
                    let mut altered = *public;
                    altered[offset] ^= 1;
                    assert!(
                        !independent.verify_reward(&altered, epoch, decoded)?,
                        "H2 mutation {offset}"
                    );
                }
                assert!(!independent.verify_reward(public, epoch + 1, decoded)?);
                assert!(SignedEconomicEnrollmentV1::decode(&wire).is_err());
                assert!(statement.unverified_proof(&wire, [2; 32], width).is_err());
                assert!(statement.unverified_proof(&wire, suite, width + 1).is_err());
                for len in 0..wire.len() {
                    assert!(statement
                        .unverified_proof(&wire[..len], suite, width)
                        .is_err());
                }
                let mut extended = wire.clone();
                extended.push(0);
                assert!(statement.unverified_proof(&extended, suite, width).is_err());
                let mut swapped = slots();
                swapped.swap(0, 1);
                assert!(ctx.statement(&request, swapped).is_err());
                ctx.parent[0] ^= 1;
                assert!(ctx
                    .statement(&request, slots())?
                    .unverified_proof(&wire, suite, width)
                    .is_err());
                ctx.parent = previous;
                ctx.position.index += 1;
                assert!(ctx
                    .statement(&request, slots())?
                    .unverified_proof(&wire, suite, width)
                    .is_err());
                ctx.position = origin;
                for count in [99, 100, 499, 500, 4999, 5000, 9999] {
                    ctx.prior_count = count;
                    assert!(ctx
                        .statement(&request, slots())?
                        .unverified_proof(&wire, suite, width)
                        .is_err());
                }
                ctx.prior_count = 10_000;
                assert!(ctx.statement(&request, slots()).is_err());
            }
        }
        let reward = |outputs| super::OpenedEnrollmentReward {
            outputs,
            claim: &claim,
            signature: &signature,
        };
        let pair = || -> Result<_> { Ok(reward(checked_pair(&recipient, &fee)?)) };
        let unit = novovm_protocol::native_economics::NOV_ATOMS_PER_NOV;
        assert_eq!(
            (cost.recipient_atoms, cost.treasury_atoms),
            (49 * unit, unit)
        );
        let wrong_amount = prepare(1, &treasury, unit + 1)?;
        let redirected = prepare(1, &treasury, 49 * unit)?;
        let forward = identity_origin_key(chain, &pin, who)?;
        let before = b.nodes.0.len();
        let mut bad_signature = signature.clone();
        bad_signature[0] ^= 1;
        let stale = NovViewingKeyClaimV2 {
            authorization_epoch: 2,
            ..claim
        };
        let stale_signature = sign(&asset, &stale.signing_bytes()?, NOV_VIEWING_KEY_CONTEXT_V2)?;
        for invalid in [
            None,
            Some(reward(checked_pair(&recipient, &wrong_amount)?)),
            Some(reward(checked_pair(&redirected, &fee)?)),
            Some(super::OpenedEnrollmentReward {
                signature: &bad_signature,
                ..pair()?
            }),
            Some(super::OpenedEnrollmentReward {
                claim: &stale,
                signature: &stale_signature,
                ..pair()?
            }),
        ] {
            assert!(b
                .review_enrollment_at(&runtime, previous, origin, 125, &request, invalid)
                .is_err());
            assert_eq!((b.root, b.nodes.0.len()), (previous, before));
            assert!(b.candidate_read(&forward)?.is_none());
        }
        let mut reversed = pair()?;
        reversed.outputs.swap(0, 1);
        assert!(b
            .review_enrollment_at(&runtime, previous, origin, 125, &request, Some(reversed))
            .is_err());
        assert_eq!(b.root, previous);
        assert!(b.candidate_read(&forward)?.is_none());
        let post =
            b.review_enrollment_at(&runtime, previous, origin, 125, &request, Some(pair()?))?;
        #[cfg(feature = "genesis-pair-qualification")]
        if let Some(public) = public_preview {
            assert_eq!(public.proposed_root, post.proposed_root);
            assert_eq!(public.statement, post.statement);
            assert_eq!(public.issued_atoms, post.issued_atoms);
            assert_eq!(public.identity_fees_atoms, post.identity_fees_atoms);
            assert_eq!(public.recovery_count(), 2);
        }
        assert_eq!(
            (
                post.issued_atoms,
                post.identity_fees_atoms,
                post.recovery_count()
            ),
            (
                INITIAL_SUPPLY_ATOMS + cost.total_issuance_atoms,
                cost.treasury_atoms,
                2
            )
        );
        view_authority::require_current(&b, &claim)?;
        assert_eq!(b.candidate_read(&forward)?.unwrap(), origin.to_bytes());
        assert_eq!(
            b.candidate_read(&origin_identity_key(chain, &pin, origin)?)?
                .unwrap(),
            who.as_bytes()
        );
        let (credential, public) = crate::native_pipeline::business::uca_registration::paid_enrollment::read_current_credential(
            chain, &pin, novovm_protocol::uca_number::ProofPositionV2::receiving(origin), |k| b.candidate_read(k),
        )?;
        assert_eq!(credential.account, account);
        assert_eq!(public, asset.public_key);
        let capture = |keys: &[crate::native_pipeline::state::frontier::DeclaredAccess]| {
            OwnedStateInput::capture(
                &b.nodes,
                b.root,
                keys,
                CaptureBudget {
                    keys: keys.len(),
                    nodes: b.nodes.0.len(),
                    bytes: b.nodes.0.values().map(Vec::len).sum(),
                },
            )
        };
        let identity_access = IdentityAccessV1::new(chain, &pin, who)?;
        identity_access.verify_first_enrollment_binding(
            &capture(identity_access.declarations())?,
            &user.public_key,
            Sha256::digest(&request).into(),
        )?;
        let grants = first
            .intent
            .economic_device_grants(&phone.public_key, false)?;
        assert_eq!(grants.len(), 2);
        for grant in grants {
            let access = ApplicationGrantAccessV1::new(grant.selector.clone())?;
            access.verify_first_enrollment_grant(
                &capture(access.declarations())?,
                &grant,
                origin.height,
            )?;
        }
        for (note, owner, key, amount) in [
            (&recipient, &account, &view, cost.recipient_atoms),
            (&fee, &owners[1], &views[1], cost.treasury_atoms),
        ] {
            let stored = super::super::private_economy::read_issued_recovery_v1(
                &b.nodes,
                b.root,
                chain,
                pin,
                note.output.note_commitment,
            )?;
            assert_eq!(
                recover_private_note(
                    chain,
                    &pin,
                    owner,
                    key,
                    &stored.output,
                    &stored.recovery_ciphertext
                )?
                .amount,
                amount
            );
        }
        assert!(b
            .review_enrollment_at(&runtime, b.root, origin, 125, &request, Some(pair()?))
            .is_err());
        assert_eq!(b.root, post.proposed_root);
        (
            [forward, origin_identity_key(chain, &pin, origin)?],
            user.public_key.clone(),
            phone.public_key.clone(),
            request,
            [recipient.output, fee.output],
            view,
        )
    };
    struct Disk(rocksdb::DB);
    impl StateNodeReader for Disk {
        fn read_node(&self, h: &NodeHash) -> Result<Option<Vec<u8>>> {
            Ok(self.0.get(h)?)
        }
    }
    let dir = std::env::temp_dir().join(format!("nov-h1-{:032x}", rand::random::<u128>()));
    std::fs::create_dir(&dir)?;
    let db = rocksdb::DB::open_default(&dir)?;
    let mut batch = rocksdb::WriteBatch::default();
    for (key, value) in &a.nodes.0 {
        batch.put(key, value);
    }
    for (key, value) in &b.nodes.0 {
        batch.put(key, value);
    }
    batch.put(b"reward-root", b.root);
    batch.put(b"candidate-root", a.root);
    db.write(batch)?;
    drop(db);
    let mut disk = Disk(rocksdb::DB::open_for_read_only(
        &rocksdb::Options::default(),
        &dir,
        false,
    )?);
    ensure!(
        disk.0.get(b"candidate-root")?.unwrap() == a.root,
        "wrong persisted root"
    );
    let supply_key = [
        super::super::private_economy::SUPPLY,
        &a.domain.economic_domain()?[..],
    ]
    .concat();
    let mut supply = vec![0; 41];
    supply[9..25].copy_from_slice(&INITIAL_SUPPLY_ATOMS.to_be_bytes());
    ensure!(
        read_state_value(&disk, h0, &supply_key)? == Some(supply.clone()),
        "incorrect H0"
    );
    supply[0] = 1;
    ensure!(
        read_state_value(&disk, a.root, &supply_key)? == Some(supply.clone()),
        "incorrect H1"
    );
    use crate::native_pipeline::{
        business::uca_application::ApplicationGrantAccessV1,
        state::frontier::{CaptureBudget, OwnedStateInput},
    };
    // Check the full reward state after closing and reopening the same store.
    assert_eq!(disk.0.get(b"reward-root")?.unwrap(), b.root);
    for key in reward_keys.iter().chain([&supply_key]) {
        let expected = b.candidate_read(key)?.context("missing reward record")?;
        assert_eq!(read_state_value(&disk, b.root, key)?, Some(expected));
    }
    let command = SignedEconomicEnrollmentV1::decode(&reward_request)?;
    let (registration, reward_binding) = command.check_shape()?;
    // Derive the expected first reward independently of the planner, and
    // actually decrypt both outputs from the reopened authenticated tree.
    let unit = novovm_protocol::native_economics::NOV_ATOMS_PER_NOV;
    let mut reward_supply = supply.clone();
    reward_supply[1..9].copy_from_slice(&1u64.to_be_bytes());
    reward_supply[9..25].copy_from_slice(&(200_000_050 * unit).to_be_bytes());
    reward_supply[25..41].copy_from_slice(&unit.to_be_bytes());
    assert_eq!(
        read_state_value(&disk, b.root, &supply_key)?,
        Some(reward_supply)
    );
    for (expected, owner, key, wrong, amount) in [
        (
            reward_notes[0],
            reward_binding.receiving_account()?,
            &reward_view,
            &views[1],
            49 * unit,
        ),
        (reward_notes[1], owners[1], &views[1], &reward_view, unit),
    ] {
        assert!(super::super::private_economy::read_issued_recovery_v1(
            &disk,
            a.root,
            chain,
            pin,
            expected.note_commitment,
        )
        .is_err());
        let restored = super::super::private_economy::read_issued_recovery_v1(
            &disk,
            b.root,
            chain,
            pin,
            expected.note_commitment,
        )?;
        assert_eq!(restored.output, expected);
        let decrypt = |view: &NovNoteViewingKeyV1| {
            recover_private_note(
                chain,
                &pin,
                &owner,
                view,
                &restored.output,
                &restored.recovery_ciphertext,
            )
        };
        assert!(decrypt(wrong).is_err());
        assert_eq!(decrypt(key)?.amount, amount);
    }
    let capture_reward = |keys: &[crate::native_pipeline::state::frontier::DeclaredAccess]| {
        OwnedStateInput::capture(
            &disk,
            b.root,
            keys,
            CaptureBudget {
                keys: keys.len(),
                nodes: b.nodes.0.len(),
                bytes: b.nodes.0.values().map(Vec::len).sum(),
            },
        )
    };
    {
        use super::super::private_economy::{economic_declarations, verified_supply};
        let domain = b.domain.economic_domain()?;
        let keys = economic_declarations(domain)?;
        let budget = CaptureBudget {
            keys: 41,
            nodes: 41 * 257,
            bytes: 1024 * 1024,
        };
        let wire = capture_reward(&keys)?.encode_witness(budget)?;
        let independent = OwnedStateInput::from_witness(b.root, &keys, &wire, budget)?;
        let stats = verified_supply(domain, |k| Ok(independent.read(k)?.map(Vec::from)))?;
        assert_eq!(stats, (1, 200_000_050 * unit, unit, 0));
        assert!(OwnedStateInput::from_witness(a.root, &keys, &wire, budget).is_err());
        let mut corrupted = wire;
        *corrupted.last_mut().unwrap() ^= 1;
        assert!(OwnedStateInput::from_witness(b.root, &keys, &corrupted, budget).is_err());
    }
    let identity = crate::native_pipeline::business::uca_identity::IdentityAccessV1::new(
        chain,
        &pin,
        registration.intent.registration.identity.as_str(),
    )?;
    identity.verify_first_enrollment_binding(
        &capture_reward(identity.declarations())?,
        &reward_user,
        Sha256::digest(&reward_request).into(),
    )?;
    for grant in registration
        .intent
        .economic_device_grants(&reward_device, false)?
    {
        let access = ApplicationGrantAccessV1::new(grant.selector.clone())?;
        access.verify_first_enrollment_grant(&capture_reward(access.declarations())?, &grant, 2)?;
    }
    // A received H0 and the first fee. Continue from that actual reward root,
    // rotate only the viewing key and prove a second applicant's fee to B.
    #[cfg(feature = "genesis-pair-qualification")]
    if prove_pair {
        use aoem_bindings::genesis_pair::Qualification;
        use novovm_protocol::{
            native_economics::reward::{Delivery, RewardContext},
            uca_number::UcaOriginV1,
        };
        use novovm_wallet::enrollment_reward::PreparedEnrollmentReward;
        let old_root = b.root;
        let next_view = NovNoteViewingKeyV1::generate()?;
        let next_claim = NovViewingKeyClaimV2 {
            viewing_public_key: next_view.public_key(),
            nullifier_key_commitment: next_view
                .nullifier_key_commitment(chain, &pin, &owners[1])?,
            ..treasury_claim
        };
        let next_sig = sign(
            &treasury,
            &next_claim.signing_bytes()?,
            NOV_VIEWING_KEY_CONTEXT_V2,
        )?;
        let rotate = sign(
            &treasury,
            &view_authority::rotation_intent(old_root, verified.digest, 2, &next_claim)?,
            view_authority::ROTATE,
        )?;
        let parent = b.rotate_view(
            &runtime,
            old_root,
            &next_claim,
            &treasury_public,
            &next_sig,
            &rotate,
        )?;
        let asset = s.generate_keypair()?;
        let request = sign_enrollment(
            &s.generate_keypair()?,
            &s.generate_keypair()?,
            &asset,
            false,
        )?;
        let account = SignedEconomicEnrollmentV1::decode(&request)?
            .check_shape()?
            .1
            .receiving_account()?;
        let view = NovNoteViewingKeyV1::generate()?;
        let claim = NovViewingKeyClaimV2 {
            chain_id: chain,
            genesis: pin,
            account,
            authorization_epoch: 1,
            viewing_public_key: view.public_key(),
            nullifier_key_commitment: view.nullifier_key_commitment(chain, &pin, &account)?,
        };
        let signature = sign(&asset, &claim.signing_bytes()?, NOV_VIEWING_KEY_CONTEXT_V2)?;
        let origin = UcaOriginV1 {
            height: 3,
            index: 0,
        };
        let context = RewardContext {
            chain,
            genesis: pin,
            position: origin,
            parent,
            prior_count: 1,
            treasury: owners[1],
        };
        let applicant = ExpectedNovRecipientAuthority {
            chain_id: chain,
            genesis: &pin,
            account: &account,
            active: true,
            authorization_epoch: 1,
            management_key_ref: spend_key_ref_v1(&asset.public_key)?,
        };
        let vault = ExpectedNovRecipientAuthority {
            account: &owners[1],
            management_key_ref: treasury_ref,
            ..applicant
        };
        let prepared = PreparedEnrollmentReward::prepare(
            &s,
            &context,
            &request,
            [
                (
                    &applicant,
                    &SignedNovViewingKey {
                        claim: &claim,
                        controller_public_key: &asset.public_key,
                        signature: &signature,
                    },
                ),
                (
                    &vault,
                    &SignedNovViewingKey {
                        claim: &next_claim,
                        controller_public_key: &treasury_public,
                        signature: &next_sig,
                    },
                ),
            ],
        )?;
        let mut proof = vec![0u8; 27968];
        prepared.with_local_witness(|public, epoch, witness| -> Result<()> {
            ensure!(
                epoch == 1
                    && Qualification::load()?.prove_reward(
                        public,
                        epoch,
                        witness,
                        proof.as_mut_slice().try_into()?
                    )?,
                "rotated reward proving failed"
            );
            Ok(())
        })?;
        let notes = prepared.into_notes();
        let claims = [&claim, &next_claim];
        let statement = context.statement(
            &request,
            std::array::from_fn(|i| Delivery {
                claim: claims[i],
                output: &notes[i].output,
                ciphertext: &notes[i].recovery_ciphertext,
            }),
        )?;
        let frame = statement.frame(
            Sha256::digest(b"NOV-H2-pair-v1/qualification/k13").into(),
            &proof,
        )?;
        let verifier = Qualification::load()?;
        let outputs = || {
            notes.each_ref().map(|n| IssueOutput {
                output: n.output,
                recovery_ciphertext: n.recovery_ciphertext.clone(),
            })
        };
        let evidence = || public_pair::RewardBinding {
            verifier: &verifier,
            claims,
            signatures: [&signature, &next_sig],
            treasury_controller: &treasury_public,
            outputs: outputs(),
            frame: &frame,
        };
        let stale = public_pair::RewardBinding {
            claims: [&claim, &treasury_claim],
            signatures: [&signature, &treasury_signature],
            ..evidence()
        };
        let err = b
            .preview_reward_binding(&runtime, parent, origin, 126, &request, stale)
            .err()
            .context("old view accepted after fee")?;
        assert!(err.to_string().contains("superseded viewing credential"));
        let public =
            b.preview_reward_binding(&runtime, parent, origin, 126, &request, evidence())?;
        assert_eq!(b.root, parent);
        let [user, fee] = outputs();
        let opened = super::OpenedEnrollmentReward {
            claim: &claim,
            signature: &signature,
            outputs: [
                LocallyOpenedIssue::check(chain, pin, user, notes[0].opening())?,
                LocallyOpenedIssue::check(chain, pin, fee, notes[1].opening())?,
            ],
        };
        let local =
            b.review_enrollment_at(&runtime, parent, origin, 126, &request, Some(opened))?;
        assert_eq!(public.proposed_root, local.proposed_root);
        assert_eq!(local.issued_atoms, 200_000_100 * unit);
        assert_eq!(local.identity_fees_atoms, 2 * unit);
        drop(disk);
        let db = rocksdb::DB::open_default(&dir)?;
        let mut batch = rocksdb::WriteBatch::default();
        for (k, v) in &b.nodes.0 {
            batch.put(k, v);
        }
        batch.put(b"reward-root", b.root);
        db.write(batch)?;
        drop(db);
        disk = Disk(rocksdb::DB::open_for_read_only(
            &rocksdb::Options::default(),
            &dir,
            false,
        )?);
        b.nodes.0.clear();
        b.root = disk
            .0
            .get(b"reward-root")?
            .context("missing rotated root")?
            .as_slice()
            .try_into()?;
        assert_eq!(b.root, public.proposed_root);
        for item in disk.0.iterator(rocksdb::IteratorMode::Start) {
            let (k, v) = item?;
            if k.len() == 32 {
                b.nodes.0.insert(k.as_ref().try_into()?, v.to_vec());
            }
        }
        view_authority::require_current(&b, &next_claim)?;
        assert!(view_authority::require_current(&b, &treasury_claim).is_err());
        for (out, key, wrong, amount) in [
            (expected[1], &views[1], &next_view, GENESIS_ALLOCATION_ATOMS),
            (reward_notes[1], &views[1], &next_view, unit),
            (notes[1].output, &next_view, &views[1], unit),
        ] {
            let stored = super::super::private_economy::read_issued_recovery_v1(
                &disk,
                b.root,
                chain,
                pin,
                out.note_commitment,
            )?;
            assert_eq!(stored.output, out);
            let decrypt = |k| {
                recover_private_note(
                    chain,
                    &pin,
                    &owners[1],
                    k,
                    &stored.output,
                    &stored.recovery_ciphertext,
                )
            };
            assert!(decrypt(wrong).is_err());
            assert_eq!(decrypt(key)?.amount, amount);
        }
        println!("Treasury rotation: A and B fee proofs under spend epoch 1, reopened candidate recovered H0 and both fees, stale A rejected");
    }
    let signed = SignedEconomicEnrollmentV1::decode(&raw)?;
    let verified = runtime.verify_paid_first_enrollment(&signed, chain, pin, 1)?;
    let grants = verified
        .intent()
        .economic_device_grants(verified.device_public_key(), true)?;
    assert!(!grants.is_empty());
    for grant in grants {
        let access = ApplicationGrantAccessV1::new(grant.selector.clone())?;
        let input = OwnedStateInput::capture(
            &disk,
            a.root,
            access.declarations(),
            CaptureBudget {
                keys: access.declarations().len(),
                nodes: a.nodes.0.len(),
                bytes: a.nodes.0.values().map(Vec::len).sum(),
            },
        )?;
        access.verify_first_enrollment_grant(&input, &grant, 1)?;
    }
    for i in 0..2 {
        let stored = super::super::private_economy::read_issued_recovery_v1(
            &disk,
            a.root,
            chain,
            pin,
            expected[i].note_commitment,
        )?;
        let decrypt = |v| {
            recover_private_note(
                chain,
                &pin,
                &owners[i],
                v,
                &stored.output,
                &stored.recovery_ciphertext,
            )
        };
        assert!(decrypt(&views[1 - i]).is_err());
        assert_eq!(decrypt(&views[i])?.amount, GENESIS_ALLOCATION_ATOMS);
    }
    // These fee and block pins are isolated authorization vectors only.
    use control::{Request, ReviewPins};
    use novovm_protocol::{
        private_nov::*,
        private_nov_k13,
        uca_spend::{AssetSpendAuthorityV3, AssetSpendIntentV3},
    };
    // Separate arithmetic profile. Never rescale or replace a received transaction.
    let (amount, fee_atoms, ceiling) = if whole_nov {
        let unit = novovm_protocol::native_economics::NOV_ATOMS_PER_NOV;
        (100 * unit, unit, unit)
    } else {
        (60, 1, 10)
    };
    let debit = amount + fee_atoms;
    let fee = PrivateNovFeePolicyV1 {
        vault: a.domain.treasury_binding,
        rate_bps: 100,
        round_up: true,
        minimum: 1,
        maximum: ceiling,
    };
    let pins = ReviewPins {
        block: [6; 32],
        contract: [7; 32],
        fee: &fee,
    };
    let worker = s.generate_keypair()?;
    let controllers = [&wallet, &treasury];
    let mut reviewed = None;
    for i in 0..2 {
        let other = 1 - i;
        let key = controllers[i];
        let ephemeral = s.generate_keypair()?;
        let null_key = views[i].nullifier_key(chain, &pin, &owners[i])?;
        let out = [
            prepare(other, controllers[other], amount)?,
            prepare(i, key, GENESIS_ALLOCATION_ATOMS - debit)?,
            prepare(1, &treasury, fee_atoms)?,
        ];
        let pubin = PrivateNovPublicInputsV1 {
            chain_id: chain,
            genesis: pin,
            anchor_height: 1,
            anchor_block_hash: pins.block,
            anchor_state_root: a.root,
            effect_contract: pins.contract,
            nullifiers: vec![private_nov_note_nullifier_v1(
                chain,
                &pin,
                &expected[i],
                &null_key,
            )],
            outputs: out.iter().map(|n| n.output).collect(),
        };
        // Both owners have fresh keys on the reopened parent. This read-only
        // check must never be treated as spend authorization for either one.
        use crate::native_pipeline::{
            business::nov_privacy::note_state::{
                check_private_nov_batch_parent, payment_program_id, payment_receipt_codec,
            },
            execution::plan::BatchContext,
        };
        let context = BatchContext {
            chain_id: chain,
            genesis_config_commitment: pin,
            protocol_commitment: phone_recovery_genesis_protocol_commitment(),
            business_program: payment_program_id(),
            semantic_version: 1,
            effect_contract: pins.contract,
            parent_block_hash: pins.block,
            parent_height: 1,
            parent_state_root: a.root,
            parent_receipt_root: empty_root(),
            parent_state_version: 1,
            receipt_codec: payment_receipt_codec(),
            height: 2,
            slot: 2,
            timestamp_unix_ms: 1,
        };
        check_private_nov_batch_parent(&disk, &context, &[&pubin], 4)?;
        assert!(check_private_nov_batch_parent(&disk, &context, &[&pubin], 3).is_err());
        assert!(check_private_nov_batch_parent(&disk, &context, &[&pubin, &pubin], 8).is_err());
        let mut wrong_parent = context;
        wrong_parent.parent_state_root = h0;
        assert!(check_private_nov_batch_parent(&disk, &wrong_parent, &[&pubin], 4).is_err());
        let intent = AssetSpendIntentV3 {
            authority: AssetSpendAuthorityV3::Controller,
            chain_id: chain,
            genesis: pin,
            payer: owners[i].as_bytes().to_vec(),
            recipient: owners[other].as_bytes().to_vec(),
            asset: NATIVE_NOV_ASSET,
            amount,
            max_fee: fee_atoms,
            nonce: 1,
            not_before_height: 2,
            expires_at_height: 3,
            authority_update: None,
            recipient_creation: None,
            authorization_epoch: 1,
            spend_key_ref: spend_key_ref_v1(&key.public_key)?,
        };
        let input = super::super::private_economy::read_issued_recovery_v1(
            &disk,
            a.root,
            chain,
            pin,
            expected[i].note_commitment,
        )?;
        let recovered = recover_private_note(
            chain,
            &pin,
            &owners[i],
            &views[i],
            &input.output,
            &input.recovery_ciphertext,
        )?;
        let witness = PrivateNovPaymentWitnessV1 {
            consumed: &[PrivateNovNoteWitnessV1 {
                opening: &recovered,
                output: input.output,
                recovery_ciphertext: &input.recovery_ciphertext,
            }],
            input_nullifier_keys: &[&null_key],
            produced: &out.each_ref().map(|n| n.witness()),
            recipient_index: 0,
            fee_outputs: &[PrivateNovFeeOutputV1 {
                index: 2,
                recipient: &owners[1],
                amount: fee_atoms,
            }],
        };
        let msg = zeroize::Zeroizing::new(pubin.checked_private_signing_bytes(&intent, &witness)?);
        let auth = sign(key, &msg, PRIVATE_NOV_SPEND_CONTEXT_V1)?;
        let statement = private_nov_k13::statement(
            &pubin,
            &fee.digest(chain, &pin, &pins.contract)?,
            &ephemeral.public_key,
        )?;
        let sig = sign(&ephemeral, &statement, private_nov_k13::SPEND_CONTEXT)?;
        let claim = viewing_claim(i)?;
        let grant = sign(key, &claim.signing_bytes()?, NOV_VIEWING_KEY_CONTEXT_V2)?;
        let req = Request {
            claim: &claim,
            viewing_authorization: &grant,
            intent: &intent,
            public: &pubin,
            witness: &witness,
            controller: &key.public_key,
            authorization: &auth,
            ephemeral: &ephemeral.public_key,
            ephemeral_signature: &sig,
        };
        if !private_nov_k13::UCA32 {
            assert_eq!(
                a.review_initial_spend(&s, &pins, &req)
                    .unwrap_err()
                    .to_string(),
                "native UCA suite for 32-byte asset account identifiers required"
            );
            continue;
        }
        let mut wrong = viewing_claim(i)?;
        wrong.nullifier_key_commitment = viewing_claim(other)?.nullifier_key_commitment;
        let swapped = sign(key, &wrong.signing_bytes()?, NOV_VIEWING_KEY_CONTEXT_V2)?;
        assert!(a
            .review_initial_spend(
                &s,
                &pins,
                &Request {
                    claim: &wrong,
                    viewing_authorization: &swapped,
                    ..req
                }
            )
            .is_err());
        assert!(a
            .review_initial_spend(
                &s,
                &pins,
                &Request {
                    authorization: &grant,
                    ..req
                }
            )
            .is_err());
        for bad in [controllers[other], &root, &device, &worker] {
            let forged = sign(bad, &msg, PRIVATE_NOV_SPEND_CONTEXT_V1)?;
            assert!(a
                .review_initial_spend(
                    &s,
                    &pins,
                    &Request {
                        controller: &bad.public_key,
                        authorization: &forged,
                        ..req
                    }
                )
                .is_err());
            assert!(a
                .review_initial_spend(
                    &s,
                    &pins,
                    &Request {
                        authorization: &forged,
                        ..req
                    }
                )
                .is_err());
        }
        assert!(a
            .review_initial_spend(
                &s,
                &pins,
                &Request {
                    controller: &views[i].public_key(),
                    ..req
                }
            )
            .is_err());
        let mut altered = pubin.clone();
        altered.outputs.swap(0, 1);
        assert!(a
            .review_initial_spend(
                &s,
                &pins,
                &Request {
                    public: &altered,
                    ..req
                }
            )
            .is_err());
        altered = pubin.clone();
        altered.chain_id += 1;
        assert!(a
            .review_initial_spend(
                &s,
                &pins,
                &Request {
                    public: &altered,
                    ..req
                }
            )
            .is_err());
        assert!(a
            .review_initial_spend(
                &s,
                &pins,
                &Request {
                    ephemeral_signature: &auth,
                    ..req
                }
            )
            .is_err());
        assert_eq!(a.reviewed.len(), i);
        if i == 1 {
            assert_eq!(
                a.review_initial_spend(&s, &pins, &req)
                    .unwrap_err()
                    .to_string(),
                "treasury cannot enter M1"
            );
            assert_eq!(a.reviewed.len(), i);
            assert_eq!(a.root, h.proposed_root);
            continue;
        }
        // Preserve the former batch safety properties against a real recovered
        // note. Admission review is read-only, not an execution receipt.
        for variant in 0..8 {
            let mut changed = pubin.clone();
            match variant {
                0 => changed.anchor_height += 1,
                1 => changed.anchor_block_hash[0] ^= 1,
                2 => changed.anchor_state_root[0] ^= 1,
                3 => changed.effect_contract[0] ^= 1,
                4 => changed.nullifiers[0][0] ^= 1,
                5 => changed.outputs[2].recovery_ciphertext_digest[0] ^= 1,
                6 => changed.outputs[1] = changed.outputs[0],
                7 => changed.outputs[0].note_commitment[0] ^= 1,
                _ => unreachable!(),
            }
            assert!(
                a.review_initial_spend(
                    &s,
                    &pins,
                    &Request {
                        public: &changed,
                        ..req
                    }
                )
                .is_err(),
                "accepted modified statement {variant}"
            );
        }
        for variant in 0..5 {
            let mut changed = intent.clone();
            match variant {
                0 => changed.authorization_epoch += 1,
                1 => changed.nonce += 1,
                2 => changed.amount += 1,
                3 => changed.max_fee = 0,
                4 => changed.recipient[0] ^= 1,
                _ => unreachable!(),
            }
            assert!(
                a.review_initial_spend(
                    &s,
                    &pins,
                    &Request {
                        intent: &changed,
                        ..req
                    }
                )
                .is_err(),
                "accepted modified signed intent {variant}"
            );
        }
        assert_eq!(a.root, h.proposed_root);
        assert!(a.reviewed.is_empty());
        a.review_initial_spend(&s, &pins, &req)?;
        assert!(a.review_initial_spend(&s, &pins, &req).is_err());
        assert_eq!(a.root, h.proposed_root);
        reviewed = Some((pubin, out, intent));
    }

    // Use the actual local review and H1 RocksDB prefix. No consensus API,
    // node admission, publication or finality is available here.
    use super::super::{
        check_private_nov_parent, payment_changes, read_private_nov_input_paths, reserve_payment,
        verify_private_nov_persisted_writes,
    };
    use crate::native_pipeline::{
        business::nov_privacy::note_state::{payment_program_id, payment_receipt_codec},
        execution::plan::BatchContext,
        state::tree::stage_state_update,
    };
    use novovm_protocol::private_nov::{self, independent::Parent};
    use std::sync::{Barrier, Mutex};

    let (payment, outputs, intent) = reviewed.context("missing authenticated H0 spend")?;
    let local_context = |public: &private_nov::PrivateNovPublicInputsV1| BatchContext {
        chain_id: chain,
        genesis_config_commitment: pin,
        protocol_commitment: phone_recovery_genesis_protocol_commitment(),
        business_program: payment_program_id(),
        semantic_version: 1,
        effect_contract: pins.contract,
        parent_block_hash: public.anchor_block_hash,
        parent_height: public.anchor_height,
        parent_state_root: public.anchor_state_root,
        parent_receipt_root: empty_root(),
        parent_state_version: public.anchor_height,
        receipt_codec: payment_receipt_codec(),
        height: public.anchor_height + 1,
        slot: public.anchor_height + 1,
        timestamp_unix_ms: 1,
    };
    let candidate = |tree: &Disk, public: &private_nov::PrivateNovPublicInputsV1| {
        let parent: NodeHash = tree
            .0
            .get(b"candidate-root")?
            .context("missing candidate head")?
            .as_slice()
            .try_into()?;
        ensure!(parent == public.anchor_state_root, "stale candidate");
        check_private_nov_parent(tree, parent, public)?;
        let keys = reserve_payment(&local_context(public), public, &mut BTreeSet::new(), 4)?;
        let writes = payment_changes(keys, public)?;
        stage_state_update(tree, parent, &writes)
    };
    // Ciphertexts are normally carried by the transaction body. Keep a
    // test-only archive of these bytes, never a second spendable index.
    let archive_key = |digest: &[u8; 32]| [b"candidate-body/".as_slice(), digest].concat();
    let load_body = |tree: &Disk, public: &PrivateNovPublicInputsV1| -> Result<Vec<Vec<u8>>> {
        public
            .outputs
            .iter()
            .map(|o| {
                let bytes = tree
                    .0
                    .get(archive_key(&o.recovery_ciphertext_digest))?
                    .context("missing body")?;
                ensure!(
                    recovery_digest(&bytes) == o.recovery_ciphertext_digest,
                    "invalid body"
                );
                Ok(bytes)
            })
            .collect()
    };
    let store = |tree: &Disk,
                 public: &private_nov::PrivateNovPublicInputsV1,
                 body: &[&[u8]],
                 abort: bool|
     -> Result<NodeHash> {
        let update = candidate(tree, public)?;
        let mut batch = rocksdb::WriteBatch::default();
        for (key, value) in update.nodes() {
            batch.put(key, value);
        }
        ensure!(
            body.len() == public.outputs.len(),
            "missing recovery ciphertext"
        );
        for (o, bytes) in public.outputs.iter().zip(body) {
            ensure!(
                recovery_digest(bytes) == o.recovery_ciphertext_digest,
                "wrong ciphertext"
            );
            batch.put(archive_key(&o.recovery_ciphertext_digest), *bytes);
        }
        batch.put(b"candidate-root", update.root());
        ensure!(!abort, "precommit abort");
        let mut opts = rocksdb::WriteOptions::default();
        opts.set_sync(true);
        tree.0.write_opt(batch, &opts)?;
        Ok(update.root())
    };
    let body = outputs.each_ref().map(|n| n.recovery_ciphertext.as_slice());
    let first_root = candidate(&disk, &payment)?.root();
    drop(disk);
    disk = Disk(rocksdb::DB::open_default(&dir)?);
    assert_eq!(
        store(&disk, &payment, &body, true).unwrap_err().to_string(),
        "precommit abort"
    );
    assert_eq!(disk.0.get(b"candidate-root")?.unwrap(), h.proposed_root);
    let mut swapped = body;
    swapped.swap(0, 2);
    assert_eq!(
        store(&disk, &payment, &swapped, false)
            .unwrap_err()
            .to_string(),
        "wrong ciphertext"
    );
    for o in &payment.outputs {
        assert!(disk
            .0
            .get(archive_key(&o.recovery_ciphertext_digest))?
            .is_none());
    }
    assert!(disk.0.get(first_root)?.is_none());
    check_private_nov_parent(&disk, h.proposed_root, &payment)?;
    // Race two submissions through one writer, as required for a single
    // process owner. This is not a distributed consensus race.
    let writer = Mutex::new(disk);
    let start = Barrier::new(2);
    let submit = || {
        start.wait();
        store(&writer.lock().unwrap(), &payment, &body, false)
    };
    let results = std::thread::scope(|scope| {
        let rival = scope.spawn(submit);
        [submit(), rival.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results.iter().find_map(|r| r.as_ref().ok()),
        Some(&first_root)
    );
    assert_eq!(
        results
            .iter()
            .find_map(|r| r.as_ref().err())
            .unwrap()
            .to_string(),
        "stale candidate"
    );
    drop(writer);
    drop(outputs);
    disk = Disk(rocksdb::DB::open_default(&dir)?);
    verify_private_nov_persisted_writes(&disk, first_root, &payment)?;
    assert!(check_private_nov_parent(&disk, first_root, &payment).is_err());
    assert_eq!(
        read_state_value(&disk, first_root, &supply_key)?,
        Some(supply.clone())
    );
    let mut recovered = Vec::new();
    let archived = load_body(&disk, &payment)?;
    for ((o, bytes), who) in payment.outputs.iter().zip(&archived).zip([1, 0, 1]) {
        recovered.push(recover_private_note(
            chain,
            &pin,
            &owners[who],
            &views[who],
            o,
            bytes,
        )?);
    }
    assert_eq!(
        recovered.iter().map(|n| n.amount).collect::<Vec<_>>(),
        vec![amount, GENESIS_ALLOCATION_ATOMS - debit, fee_atoms]
    );
    let change = &recovered[1];
    let null_key = views[0].nullifier_key(chain, &pin, &owners[0])?;
    let next = [
        prepare(1, &treasury, amount)?,
        prepare(
            0,
            &wallet,
            change
                .amount
                .checked_sub(debit)
                .context("change underflow")?,
        )?,
        prepare(1, &treasury, fee_atoms)?,
    ];
    let second = private_nov::PrivateNovPublicInputsV1 {
        anchor_height: 2,
        anchor_block_hash: payment.digest()?,
        anchor_state_root: first_root,
        nullifiers: vec![private_nov::private_nov_note_nullifier_v1(
            chain,
            &pin,
            &payment.outputs[1],
            &null_key,
        )],
        outputs: next.iter().map(|n| n.output).collect(),
        ..payment.clone()
    };
    let mut next_intent = intent.clone();
    next_intent.nonce += 1;
    next_intent.not_before_height += 1;
    next_intent.expires_at_height += 1;
    let next_witness = private_nov::PrivateNovPaymentWitnessV1 {
        consumed: &[private_nov::PrivateNovNoteWitnessV1 {
            opening: change,
            output: payment.outputs[1],
            recovery_ciphertext: &archived[1],
        }],
        input_nullifier_keys: &[&null_key],
        produced: &next.each_ref().map(|n| n.witness()),
        recipient_index: 0,
        fee_outputs: &[private_nov::PrivateNovFeeOutputV1 {
            index: 2,
            recipient: &owners[1],
            amount: fee_atoms,
        }],
    };
    let paths = read_private_nov_input_paths(&disk, &second, next_witness.consumed)?;
    ensure!(
        paths.len() == 1 && !paths[0].is_empty(),
        "missing authenticated change path"
    );
    let payer = Account::try_from(next_intent.payer.as_slice()).map_err(anyhow::Error::msg)?;
    let current = read_account_authority_with(chain, &pin, &payer, |k| {
        read_state_value(&disk, first_root, k)
    })?;
    ensure!(
        current == a.founder_controller && current.active,
        "changed controller"
    );
    let parent = Parent {
        chain_id: chain,
        genesis: pin,
        height: 2,
        block_hash: payment.digest()?,
        root: first_root,
        effect_contract: pins.contract,
        controller_account: next_intent.payer.as_slice().try_into()?,
        active_controller: Some((current.management_key_ref, current.current_spend_epoch)),
        fee: &fee,
    };
    let one_time = s.generate_keypair()?;
    let (statement, msg) = parent.review_statement::<anyhow::Error, _>(
        &second,
        &next_intent,
        &next_witness,
        &one_time.public_key,
        zeroize::Zeroizing::new,
        |root, k| read_state_value(&disk, *root, k),
    )?;
    let auth = sign(&wallet, &msg, private_nov::PRIVATE_NOV_SPEND_CONTEXT_V1)?;
    let signature = sign(&one_time, &statement, private_nov_k13::SPEND_CONTEXT)?;
    s.verify(
        &wallet.public_key,
        &msg,
        private_nov::PRIVATE_NOV_SPEND_CONTEXT_V1,
        &auth,
    )?;
    s.verify(
        &one_time.public_key,
        &statement,
        private_nov_k13::SPEND_CONTEXT,
        &signature,
    )?;
    let last = store(
        &disk,
        &second,
        &next.each_ref().map(|n| n.recovery_ciphertext.as_slice()),
        false,
    )?;
    drop(next);
    drop(disk);
    let disk = Disk(rocksdb::DB::open_for_read_only(
        &rocksdb::Options::default(),
        &dir,
        false,
    )?);
    ensure!(
        disk.0.get(b"candidate-root")?.unwrap() == last,
        "wrong reopened payment root"
    );
    for item in [&payment, &second] {
        verify_private_nov_persisted_writes(&disk, last, item)?;
        assert_eq!(
            check_private_nov_parent(&disk, last, item)
                .unwrap_err()
                .to_string(),
            "private NOV identifier already spent"
        );
        let archived = load_body(&disk, item)?;
        let spent = if item.anchor_height == 1 {
            debit
        } else {
            debit * 2
        };
        for (((o, bytes), who), expected_amount) in item
            .outputs
            .iter()
            .zip(archived)
            .zip([1, 0, 1])
            .zip([amount, GENESIS_ALLOCATION_ATOMS - spent, fee_atoms])
        {
            assert_eq!(
                recover_private_note(chain, &pin, &owners[who], &views[who], o, &bytes)?.amount,
                expected_amount
            );
        }
    }
    assert_eq!(read_state_value(&disk, last, &supply_key)?, Some(supply));
    drop(disk);
    rocksdb::DB::destroy(&rocksdb::Options::default(), &dir)?;
    Ok(())
}
