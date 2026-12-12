//! Offline-only mathematical vector. Never supply real key material.
//! Outputs include test openings and a disposable viewing seed. Keep local.
#![cfg(all(
    feature = "native-client",
    feature = "k13-uca32-six-research",
    feature = "k13-android-offline"
))]
use anyhow::{ensure, Context, Result};
use novovm_aoem_crypto::{AoemCrypto, AoemMldsaParameterSet, MldsaKeyPair, MldsaRuntime};
use novovm_exec::nov_payment_proof::{
    NovPaymentProofSession, NovWalletInputPath, NovWalletPathBranch,
};
use novovm_node::native_pipeline::state::tree;
use novovm_protocol::{
    native_query::AccountId,
    private_nov::{
        private_note_state_key_v1, private_nov_note_nullifier_v1, private_nov_owner_reference,
        PrivateNovFeeOutputV1, PrivateNovFeePolicyV1, PrivateNovPaymentWitnessV1,
        PrivateNovPublicInputsV1,
    },
    uca_spend::{spend_key_ref_v1, AssetSpendAuthorityV3, AssetSpendIntentV3, NATIVE_NOV_ASSET},
};
use novovm_protocol::{
    private_nov::PrivateNovNoteWitnessV1,
    private_nov_k13::{self, MAX_PATH_DEPTH},
};
use novovm_wallet::{
    prepare_private_note, ExpectedNovRecipientAuthority, NovNoteViewingKeyV1, NovViewingKeyClaimV2,
    PreparedPrivateNote, SignedNovViewingKey, NOV_VIEWING_KEY_CONTEXT_V2,
};
use std::io::Write;

use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, env, fs, path::Path};
use zeroize::Zeroizing;

struct Wallet {
    account: AccountId,
    controller: MldsaKeyPair,
    reference: [u8; 32],
    viewing: NovNoteViewingKeyV1,
}

impl Wallet {
    fn generate(signer: &MldsaRuntime) -> Result<Self> {
        let controller = signer.generate_keypair()?;
        let digest: [u8; 32] = Sha256::digest(&controller.public_key).into();
        let account = AccountId::Bytes32(digest);
        Ok(Self {
            account,
            reference: spend_key_ref_v1(&controller.public_key)?,
            controller,
            viewing: NovNoteViewingKeyV1::generate()?,
        })
    }

    fn sign(
        &self,
        signer: &MldsaRuntime,
        message: &[u8],
        domain: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>> {
        Ok(Zeroizing::new(signer.sign(
            &self.controller.public_key,
            &self.controller.expanded_secret_key,
            message,
            domain,
        )?))
    }

    fn prepare_note(
        &self,
        signer: &MldsaRuntime,
        chain_id: u64,
        genesis: &[u8; 32],
        amount: u128,
    ) -> Result<PreparedPrivateNote> {
        let claim = NovViewingKeyClaimV2 {
            chain_id,
            genesis: *genesis,
            account: self.account.clone(),
            authorization_epoch: 1,
            viewing_public_key: self.viewing.public_key(),
            nullifier_key_commitment: self.viewing.nullifier_key_commitment(
                chain_id,
                genesis,
                &self.account,
            )?,
        };
        let signature = self.sign(signer, &claim.signing_bytes()?, NOV_VIEWING_KEY_CONTEXT_V2)?;
        prepare_private_note(
            signer,
            &ExpectedNovRecipientAuthority {
                chain_id,
                genesis,
                account: &self.account,
                active: true,
                authorization_epoch: claim.authorization_epoch,
                management_key_ref: self.reference,
            },
            &SignedNovViewingKey {
                claim: &claim,
                controller_public_key: &self.controller.public_key,
                signature: &signature,
            },
            amount,
        )
    }
}

struct Empty;

impl tree::StateNodeReader for Empty {
    fn read_node(&self, _: &tree::NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct OfflineParent {
    root: tree::NodeHash,
    nodes: BTreeMap<tree::NodeHash, Vec<u8>>,
}

impl tree::StateNodeReader for OfflineParent {
    fn read_node(&self, hash: &tree::NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(self.nodes.get(hash).cloned())
    }
}

fn path(reader: &OfflineParent, key: &[u8], value: &[u8]) -> Result<Vec<NovWalletPathBranch>> {
    tree::read_state_membership_v1(reader, reader.root, key, value)?
        .context("missing from the reopened parent")?
        .into_iter()
        .map(|branch| {
            Ok(NovWalletPathBranch {
                bit: branch.bit.try_into()?,
                sibling: branch.sibling,
            })
        })
        .collect()
}

fn bytes32(s: &[u8]) -> Result<[u8; 32]> {
    ensure!(s.len() == 64, "expected SHA-256 hex");
    let mut value = [0; 32];
    for (byte, pair) in value.iter_mut().zip(s.chunks_exact(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair)?, 16)?;
    }
    Ok(value)
}

fn encode_note(bytes: &mut Vec<u8>, note: &PrivateNovNoteWitnessV1<'_>) {
    bytes.extend(note.opening.owner_reference());
    bytes.extend(note.opening.amount.to_be_bytes());
    bytes.extend(note.opening.blinding);
    bytes.extend(note.output.recovery_ciphertext_digest);
    bytes.extend(note.opening.nullifier_key_commitment);
}

fn encode_path<'a>(
    bytes: &mut Vec<u8>,
    branches: impl Iterator<Item = &'a NovWalletPathBranch>,
) -> Result<()> {
    let start = bytes.len();
    bytes.push(0);
    for branch in branches {
        ensure!(
            u16::from(bytes[start]) < MAX_PATH_DEPTH,
            "NOV B2 path exceeds the fixed circuit profile"
        );
        bytes[start] += 1;
        bytes.push(branch.bit);
        bytes.extend(branch.sibling);
    }
    Ok(())
}

#[test]
#[ignore = "requires pinned Windows AOEM and an empty local output directory"]
fn offline_six() -> Result<()> {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(run)?
        .join()
        .map_err(|_| anyhow::anyhow!("vector failed"))?
}
fn run() -> Result<()> {
    let library = env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("missing library")?;
    let library = Path::new(&library);
    let checksum = bytes32(b"cfbe718b4993f864612bff75318bd59cbd1511df6948cda955933663154597d1")?;
    let output = env::var_os("NOV_OFFLINE_VECTOR").context("missing local test dir")?;
    let output = Path::new(&output);
    ensure!(!output.exists() && output.is_absolute());
    let chain_id = 0x5553413332544553u64;
    let genesis = Sha256::digest(b"OFFLINE ONLY / UCA32 SIX / NO LEDGER").into();
    let crypto = AoemCrypto::open(library, checksum)?;
    let signer = crypto.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    let payer = Wallet::generate(&signer)?;
    let recipient = Wallet::generate(&signer)?;
    let vault = Wallet::generate(&signer)?;
    let input = payer.prepare_note(&signer, chain_id, &genesis, 111)?;
    let receive = recipient.prepare_note(&signer, chain_id, &genesis, 100)?;
    let change = payer.prepare_note(&signer, chain_id, &genesis, 9)?;
    let collected = vault.prepare_note(&signer, chain_id, &genesis, 2)?;
    for (wallet, note, amount) in [
        (&payer, &input, 111),
        (&recipient, &receive, 100),
        (&payer, &change, 9),
        (&vault, &collected, 2),
    ] {
        let mut opened = novovm_wallet::recover_private_note(
            chain_id,
            &genesis,
            &wallet.account,
            &wallet.viewing,
            &note.output,
            &note.recovery_ciphertext,
        )?;
        ensure!(opened.amount == amount && opened.owner == wallet.account);
        use zeroize::Zeroize;
        opened.amount.zeroize();
        opened.blinding.zeroize();
        let other = if wallet.account == payer.account {
            &recipient
        } else {
            &payer
        };
        ensure!(novovm_wallet::recover_private_note(
            chain_id,
            &genesis,
            &other.account,
            &other.viewing,
            &note.output,
            &note.recovery_ciphertext
        )
        .is_err());
    }
    let spent = payer
        .viewing
        .nullifier_key(chain_id, &genesis, &payer.account)?;
    let note_key = private_note_state_key_v1(chain_id, &genesis, &input.output.note_commitment)?;

    let mut changes = vec![tree::StateChange::Put {
        key: note_key.clone(),
        value: input.output.recovery_ciphertext_digest.to_vec(),
    }];
    // Add distinct real encrypted fixture notes until Patricia yields exactly six branches.
    let (initial, note_path) = loop {
        let update = tree::stage_state_update(&Empty, tree::empty_root(), &changes)?;
        let tree = OfflineParent {
            root: update.root(),
            nodes: update.nodes().clone(),
        };
        let branches = path(&tree, &note_key, &input.output.recovery_ciphertext_digest)?;
        if branches.len() == 6 {
            break (tree, branches);
        }
        ensure!(branches.len() < 6 && changes.len() < 1024);
        let extra = payer.prepare_note(&signer, chain_id, &genesis, 1)?;
        changes.push(tree::StateChange::Put {
            key: private_note_state_key_v1(chain_id, &genesis, &extra.output.note_commitment)?,
            value: extra.output.recovery_ciphertext_digest.to_vec(),
        });
    };
    let intent = AssetSpendIntentV3 {
        authority: AssetSpendAuthorityV3::Controller,
        chain_id,
        genesis,
        payer: payer.account.as_bytes().to_vec(),
        authorization_epoch: 1,
        spend_key_ref: payer.reference,
        recipient: recipient.account.as_bytes().to_vec(),
        asset: NATIVE_NOV_ASSET,
        amount: 100,
        max_fee: 2,
        nonce: 1,
        not_before_height: 5,
        expires_at_height: 7,
        authority_update: None,
        recipient_creation: None,
    };
    let public = PrivateNovPublicInputsV1 {
        chain_id,
        genesis,
        anchor_height: 4,
        anchor_block_hash: Sha256::digest(b"NOV offline wallet qualification pre-grant").into(),
        anchor_state_root: initial.root,
        effect_contract: Sha256::digest(b"NOV offline wallet qualification fee profile").into(),
        nullifiers: vec![private_nov_note_nullifier_v1(
            chain_id,
            &genesis,
            &input.output,
            &spent,
        )],
        outputs: vec![receive.output, change.output, collected.output],
    };
    let one_time = signer.generate_keypair()?;
    let key = one_time.public_key.as_slice().try_into()?;

    let input_path = note_path.into_iter().rev().map(Some).collect::<Vec<_>>();
    let spent_seed = payer.viewing.protected_seed();
    let witness = PrivateNovPaymentWitnessV1 {
        consumed: &[input.witness()],
        input_nullifier_keys: &[&spent],
        produced: &[receive.witness(), change.witness(), collected.witness()],
        recipient_index: 0,
        fee_outputs: &[PrivateNovFeeOutputV1 {
            index: 2,
            recipient: &vault.account,
            amount: 2,
        }],
    };
    let fee = PrivateNovFeePolicyV1 {
        vault: private_nov_owner_reference(&vault.account),
        rate_bps: 200,
        round_up: false,
        minimum: 0,
        maximum: 1000,
    };
    let input = NovWalletInputPath {
        nullifier_seed: &spent_seed,
        state_path: &input_path,
    };

    export_vector(
        output, &signer, &intent, &one_time, &witness, &input, &public, &fee,
    )?;
    review_round_trip(
        output, initial, &signer, &payer, &recipient, &vault, &public, &intent, &witness, key, &fee,
    )
}

#[allow(clippy::too_many_arguments)]
fn export_vector(
    output: &Path,
    signer: &MldsaRuntime,
    intent: &AssetSpendIntentV3,
    one_time: &MldsaKeyPair,
    payment: &PrivateNovPaymentWitnessV1<'_>,
    input: &NovWalletInputPath<'_>,
    public: &PrivateNovPublicInputsV1,
    fee: &PrivateNovFeePolicyV1,
) -> Result<()> {
    let key = one_time.public_key.as_slice().try_into()?;
    let chain_id = public.chain_id;
    let genesis = public.genesis;
    NovPaymentProofSession::check_k13_wallet_shape(intent, key, payment, input)?;
    let _approved = Zeroizing::new(public.checked_private_signing_bytes(intent, payment)?);
    fee.check_allocations(intent.amount, payment.fee_outputs)?;
    let digest = fee.digest(chain_id, &genesis, &public.effect_contract)?;
    let signed = private_nov_k13::statement(public, &digest, key)?;
    let sig = signer.sign(
        key,
        &one_time.expanded_secret_key,
        &signed,
        private_nov_k13::SPEND_CONTEXT,
    )?;
    signer.verify(key, &signed, private_nov_k13::SPEND_CONTEXT, &sig)?;
    let mut witness = Zeroizing::new(Vec::with_capacity(1672 + private_nov_k13::RECIPIENT_BYTES));
    witness.extend(&intent.payer);
    witness.extend(&intent.recipient);
    witness.extend(intent.authorization_epoch.to_be_bytes());
    witness.extend(intent.amount.to_be_bytes());
    witness.extend(intent.max_fee.to_be_bytes());
    witness.extend(intent.nonce.to_be_bytes());
    witness.extend(intent.not_before_height.to_be_bytes());
    witness.extend(intent.expires_at_height.to_be_bytes());
    witness.extend(intent.spend_key_ref);
    encode_note(&mut witness, &payment.consumed[0]);
    witness.extend(payment.consumed[0].recovery_ciphertext);
    encode_path(&mut witness, input.state_path.iter().rev().flatten())?;
    witness.extend(input.nullifier_seed);
    // The offline circuit leaves controller and grant checks to the asset
    // gate. The shared witness decoder still expects these empty fields.
    witness.extend([0; 36]);
    for (i, note) in payment.produced.iter().enumerate() {
        witness.push(if i == payment.recipient_index {
            0
        } else if payment
            .fee_outputs
            .iter()
            .any(|allocation| allocation.index == i)
        {
            2
        } else {
            1
        });
        encode_note(&mut witness, note);
    }
    witness.extend(fee.vault);
    witness.extend(fee.rate_bps.to_be_bytes());
    witness.push(u8::from(fee.round_up));
    witness.extend(fee.minimum.to_be_bytes());
    witness.extend(fee.maximum.to_be_bytes());

    let body = &witness;
    let statement = &signed;
    let mut payload = Zeroizing::new(Vec::with_capacity(
        16 + statement.len() + private_nov_k13::PUBLIC_BYTES + 67 + body.len(),
    ));
    payload.extend(private_nov_k13::FRAME);
    payload.extend(1u64.to_le_bytes());
    payload.extend(statement);
    payload.extend(private_nov_k13::public_bytes(public)?);
    payload.extend(fee.vault);
    payload.extend(fee.rate_bps.to_be_bytes());
    payload.push(u8::from(fee.round_up));
    payload.extend(fee.minimum.to_be_bytes());
    payload.extend(fee.maximum.to_be_bytes());
    payload.extend_from_slice(body);

    fs::create_dir(output)?;
    let mut side = fs::File::create_new(output.join("public.bin"))?;
    side.write_all(key)?;
    side.write_all(&sig)?;
    for note in payment.produced {
        side.write_all(note.recovery_ciphertext)?;
    }
    fs::File::create_new(output.join("header.bin"))?.write_all(&payload[..547])?;
    fs::File::create_new(output.join("six.frame"))?.write_all(&payload)?;
    println!(
        "offline_vector=true path_depth={} frame_bytes={} outputs=3",
        input.state_path.len(),
        payload.len()
    );
    Ok(())
}

// Arithmetic + state-tree qualification only. No execution approval, published
// root, node RPC, controller secret export, or consensus receipt.
#[allow(clippy::too_many_arguments)]
fn review_round_trip(
    output: &Path,
    initial: OfflineParent,
    signer: &MldsaRuntime,
    payer: &Wallet,
    recipient: &Wallet,
    vault: &Wallet,
    public: &PrivateNovPublicInputsV1,
    intent: &AssetSpendIntentV3,
    payment: &PrivateNovPaymentWitnessV1<'_>,
    one_time: &[u8],
    fee: &PrivateNovFeePolicyV1,
) -> Result<()> {
    use novovm_protocol::private_nov::{
        independent::Parent, private_nullifier_state_key_v1, PRIVATE_NOV_SPEND_CONTEXT_V1,
    };
    let chain = public.chain_id;
    let genesis = public.genesis;
    let step = |mut state: OfflineParent,
                owner: &Wallet,
                tx: &PrivateNovPublicInputsV1,
                intent: &AssetSpendIntentV3,
                witness: &PrivateNovPaymentWitnessV1<'_>,
                key: &[u8]|
     -> Result<OfflineParent> {
        let parent = Parent {
            chain_id: chain,
            genesis,
            height: tx.anchor_height,
            block_hash: tx.anchor_block_hash,
            root: state.root,
            effect_contract: public.effect_contract,
            controller_account: owner.account.as_bytes().try_into()?,
            active_controller: Some((owner.reference, 1)),
            fee,
        };
        let (_, message) = parent.review_statement::<anyhow::Error, _>(
            tx,
            intent,
            witness,
            key,
            Zeroizing::new,
            |root, k| tree::read_state_value(&state, *root, k),
        )?;
        let sig = owner.sign(signer, &message, PRIVATE_NOV_SPEND_CONTEXT_V1)?;
        signer.verify(
            &owner.controller.public_key,
            &message,
            PRIVATE_NOV_SPEND_CONTEXT_V1,
            &sig,
        )?;
        ensure!(signer
            .verify(
                &vault.controller.public_key,
                &message,
                PRIVATE_NOV_SPEND_CONTEXT_V1,
                &sig
            )
            .is_err());
        let spent = private_nullifier_state_key_v1(chain, &genesis, &tx.nullifiers[0])?;
        let mut effects = vec![tree::StateChange::Put {
            key: spent.clone(),
            value: vec![1],
        }];
        for out in &tx.outputs {
            effects.push(tree::StateChange::Put {
                key: private_note_state_key_v1(chain, &genesis, &out.note_commitment)?,
                value: out.recovery_ciphertext_digest.to_vec(),
            });
        }
        let update = tree::stage_state_update(&state, state.root, &effects)?;
        state.nodes.extend(update.nodes().clone());
        state.root = update.root();
        let encoded = postcard::to_allocvec(&state)?;
        drop(state);
        let reopened: OfflineParent = postcard::from_bytes(&encoded)?;
        ensure!(
            tree::read_state_value(&reopened, reopened.root, &spent)?.as_deref() == Some(&[1][..])
        );
        for out in &tx.outputs {
            let k = private_note_state_key_v1(chain, &genesis, &out.note_commitment)?;
            path(&reopened, &k, &out.recovery_ciphertext_digest)?;
        }
        // Re-anchor the same spend so rejection cannot be due just to an old root.
        let replay = PrivateNovPublicInputsV1 {
            chain_id: chain,
            genesis,
            anchor_height: tx.anchor_height,
            anchor_block_hash: tx.anchor_block_hash,
            anchor_state_root: reopened.root,
            effect_contract: tx.effect_contract,
            nullifiers: tx.nullifiers.clone(),
            outputs: tx.outputs.clone(),
        };
        let replay_parent = Parent {
            root: reopened.root,
            ..parent
        };
        let failure = replay_parent
            .review_statement::<anyhow::Error, _>(
                &replay,
                intent,
                witness,
                key,
                Zeroizing::new,
                |root, k| tree::read_state_value(&reopened, *root, k),
            )
            .err()
            .context("replay accepted")?;
        ensure!(matches!(
            failure.downcast_ref::<novovm_protocol::private_nov::PrivateNovInputError>(),
            Some(novovm_protocol::private_nov::PrivateNovInputError::Nullifier)
        ));

        Ok(reopened)
    };
    let state = step(initial, payer, public, intent, payment, one_time)?;
    let incoming = &payment.produced[0];
    let mut opening = novovm_wallet::recover_private_note(
        chain,
        &genesis,
        &recipient.account,
        &recipient.viewing,
        &incoming.output,
        incoming.recovery_ciphertext,
    )?;
    let spend = recipient
        .viewing
        .nullifier_key(chain, &genesis, &recipient.account)?;
    let send = payer.prepare_note(signer, chain, &genesis, 50)?;
    let change = recipient.prepare_note(signer, chain, &genesis, 49)?;
    let charge = vault.prepare_note(signer, chain, &genesis, 1)?;
    let tx = PrivateNovPublicInputsV1 {
        chain_id: chain,
        genesis,
        anchor_height: 5,
        anchor_block_hash: Sha256::digest(b"offline next parent").into(),
        anchor_state_root: state.root,
        effect_contract: public.effect_contract,
        nullifiers: vec![private_nov_note_nullifier_v1(
            chain,
            &genesis,
            &incoming.output,
            &spend,
        )],
        outputs: vec![send.output, change.output, charge.output],
    };
    let next = AssetSpendIntentV3 {
        authority: AssetSpendAuthorityV3::Controller,
        chain_id: chain,
        genesis,
        payer: recipient.account.as_bytes().to_vec(),
        authorization_epoch: 1,
        spend_key_ref: recipient.reference,
        recipient: payer.account.as_bytes().to_vec(),
        asset: NATIVE_NOV_ASSET,
        amount: 50,
        max_fee: 1,
        nonce: 1,
        not_before_height: 6,
        expires_at_height: 8,
        authority_update: None,
        recipient_creation: None,
    };
    let witness = PrivateNovPaymentWitnessV1 {
        consumed: &[PrivateNovNoteWitnessV1 {
            opening: &opening,
            output: incoming.output,
            recovery_ciphertext: incoming.recovery_ciphertext,
        }],
        input_nullifier_keys: &[&spend],
        produced: &[send.witness(), change.witness(), charge.witness()],
        recipient_index: 0,
        fee_outputs: &[PrivateNovFeeOutputV1 {
            index: 2,
            recipient: &vault.account,
            amount: 1,
        }],
    };
    let signing = signer.generate_keypair()?;
    let note_key = private_note_state_key_v1(chain, &genesis, &incoming.output.note_commitment)?;
    let branches = path(
        &state,
        &note_key,
        &incoming.output.recovery_ciphertext_digest,
    )?;
    // Keep full membership even when the resulting tree exceeds this proof suite.
    let input_path = branches.into_iter().rev().map(Some).collect::<Vec<_>>();
    let seed = recipient.viewing.protected_seed();
    let input = NovWalletInputPath {
        nullifier_seed: &seed,
        state_path: &input_path,
    };
    let end = step(state, recipient, &tx, &next, &witness, &signing.public_key)?;
    use zeroize::Zeroize;
    if input_path.len() <= usize::from(MAX_PATH_DEPTH) {
        export_vector(
            &output.join("respend"),
            signer,
            &next,
            &signing,
            &witness,
            &input,
            &tx,
            fee,
        )?;
    } else {
        println!(
            "respend_export=unsupported_depth actual={}",
            input_path.len()
        );
    }
    opening.blinding.zeroize();
    opening.amount.zeroize();
    ensure!(tree::read_state_value(
        &end,
        end.root,
        &private_nullifier_state_key_v1(chain, &genesis, &public.nullifiers[0])?
    )?
    .is_some());
    println!("offline_state_steps=2 local_reopens=2 rejected_replays=2 consensus=false");
    Ok(())
}
