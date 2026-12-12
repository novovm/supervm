//! Offline wallet qualification against the actual packaged AOEM library.
use crate::{
    export_k13_offline_payment, prepare_private_note, ExpectedNovRecipientAuthority,
    K13OfflinePayment, NovNoteViewingKeyV1, NovViewingKeyClaimV2, PreparedPrivateNote,
    SignedNovViewingKey, NOV_VIEWING_KEY_CONTEXT_V2,
};
use anyhow::{ensure, Context, Result};
use novovm_aoem_crypto::{AoemCrypto, AoemMldsaParameterSet, MldsaKeyPair, MldsaRuntime};
use novovm_exec::nov_payment_proof::{
    NovPaymentProofSession, NovWalletInputPath, NovWalletPathBranch,
};
use novovm_protocol::{
    native_query::AccountId,
    private_nov::{
        private_note_state_key_v1, private_nov_note_nullifier_v1, private_nov_owner_reference,
        PrivateNovFeeOutputV1, PrivateNovFeePolicyV1, PrivateNovPaymentWitnessV1,
        PrivateNovPublicInputsV1, PrivateNovTransactionV1,
    },
    uca_spend::{spend_key_ref_v1, AssetSpendAuthorityV3, AssetSpendIntentV3, NATIVE_NOV_ASSET},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};
use zeroize::Zeroizing;

pub(crate) mod native_pipeline {
    pub mod state {
        pub use crate::android_k13::tree;
        pub mod frontier {
            // Required by the included codec's unused access-declaration helpers.
            pub struct DeclaredAccess {
                pub key: Vec<u8>,
                pub may_put: bool,
                pub may_delete: bool,
            }
        }
    }
}

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

struct Wallet {
    account: AccountId,
    controller: MldsaKeyPair,
    reference: [u8; 32],
    viewing: NovNoteViewingKeyV1,
}

impl Wallet {
    fn generate(signer: &MldsaRuntime, short_address: bool) -> Result<Self> {
        let controller = signer.generate_keypair()?;
        let digest: [u8; 32] = Sha256::digest(&controller.public_key).into();
        let account = if short_address {
            AccountId::Bytes20(digest[..20].try_into()?)
        } else {
            AccountId::Bytes32(digest)
        };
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

// Canonical one-page controller layout from native uca_spend_state.rs.
// Used exclusively to supply a local fixture to the unmodified Patricia tree.
#[derive(Serialize)]
struct IsolatedController<'a> {
    account: &'a [u8],
    asset: u8,
    active: bool,
    current_spend_epoch: u64,
    management_key_ref: tree::NodeHash,
    recovery_key_ref: Option<tree::NodeHash>,
}

struct Empty;

impl tree::StateNodeReader for Empty {
    fn read_node(&self, _: &tree::NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

#[derive(Deserialize, Serialize)]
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

// No chain authority. Ephemeral keys and an isolated Patricia parent are
// confined to this opt-in on-device interoperability check.
#[cfg(feature = "k13-android-profile")]
#[path = "k13_profile.rs"]
pub(crate) mod profile;
fn export(
    _dir: &Path,
    amount: u128,
    #[cfg(feature = "k13-android-profile")] crypto: &AoemCrypto,
    #[cfg(feature = "k13-android-profile")] prover: &mut NovPaymentProofSession,
) -> Result<(Vec<u8>, Vec<u8>)> {
    ensure!(
        (50..=50000).contains(&amount),
        "amount outside test fee range"
    );
    let charge = amount / 50;
    #[cfg(not(feature = "k13-android-profile"))]
    let crypto = runtime(_dir)?;
    #[cfg(feature = "k13-android-profile")]
    let prep = std::time::Instant::now();
    let signer = crypto.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    let payer = Wallet::generate(&signer, false)?;
    let recipient = Wallet::generate(&signer, true)?;
    let vault = Wallet::generate(&signer, false)?;
    let chain_id = 91129655606029;
    let genesis = bytes32(b"f8396bae7c0150eef98ab2f1532057b706a5576b89c149c12561ef5d6b847ec6")?;
    let input = payer.prepare_note(&signer, chain_id, &genesis, amount + charge + 9)?;
    let receive = recipient.prepare_note(&signer, chain_id, &genesis, amount)?;
    let change = payer.prepare_note(&signer, chain_id, &genesis, 9)?;
    let collected = vault.prepare_note(&signer, chain_id, &genesis, charge)?;
    let spent = payer
        .viewing
        .nullifier_key(chain_id, &genesis, &payer.account)?;
    let note_key = private_note_state_key_v1(chain_id, &genesis, &input.output.note_commitment)?;
    let mut prefix = uca_state_domain::domain(chain_id, &genesis, b"/account/")?;
    prefix.push(payer.account.as_bytes().len().try_into()?);
    prefix.extend_from_slice(payer.account.as_bytes());
    let mut page = [0; 256];
    let page = postcard::to_slice(
        &IsolatedController {
            account: payer.account.as_bytes(),
            asset: NATIVE_NOV_ASSET,
            active: true,
            current_spend_epoch: 1,
            management_key_ref: payer.reference,
            recovery_key_ref: None,
        },
        &mut page,
    )?;
    let mut changes = record_pages::record_changes(&prefix, page, 256)?;
    changes.push(tree::StateChange::Put {
        key: note_key.clone(),
        value: input.output.recovery_ciphertext_digest.to_vec(),
    });
    let initial = tree::stage_state_update(&Empty, tree::empty_root(), &changes)?;
    let initial = OfflineParent {
        root: initial.root(),
        nodes: initial.nodes().clone(),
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
        amount,
        max_fee: charge,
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
    let note_path = path(
        &initial,
        &note_key,
        &input.output.recovery_ciphertext_digest,
    )?;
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
            amount: charge,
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
    #[cfg(not(feature = "k13-android-profile"))]
    let mut prover = crypto.open_offline_k13_wallet_proof()?;
    #[cfg(feature = "k13-android-profile")]
    profile::record("wallet_prep_us", prep);
    let tx = export_k13_offline_payment(
        #[cfg(not(feature = "k13-android-profile"))]
        &mut prover,
        #[cfg(feature = "k13-android-profile")]
        prover,
        K13OfflinePayment {
            public,
            intent: &intent,
            fee: &fee,
            witness: &witness,
            input: &input,
            one_time_public_key: key,
        },
        1024 * 1024,
        |key, domain, message| {
            #[cfg(feature = "k13-android-profile")]
            let start = std::time::Instant::now();
            let signature =
                Zeroizing::new(signer.sign(key, &one_time.expanded_secret_key, message, domain)?);

            #[cfg(feature = "k13-android-profile")]
            profile::record("sign_us", start);
            Ok(signature.as_slice().try_into()?)
        },
    )?;
    let policy = postcard::to_allocvec(&(
        fee.vault,
        fee.rate_bps,
        fee.round_up,
        fee.minimum,
        fee.maximum,
    ))?;
    Ok((tx, policy))
}

use novovm_sdk_mobile_ffi::jni::{
    objects::{JClass, JObject, JString},
    sys::jobjectArray,
    JNIEnv,
};
#[no_mangle]
pub extern "system" fn Java_org_novovm_wallet_WalletSdk_exportK13OfflineCheck(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    directory: JString<'_>,
    amount: i64,
) -> jobjectArray {
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<jobjectArray> {
            let dir: String = env.get_string(&directory)?.into();
            #[cfg(feature = "k13-android-profile")]
            let (tx, policy) = profile::submit(dir, amount)?;
            #[cfg(not(feature = "k13-android-profile"))]
            let (tx, policy) = std::thread::Builder::new()
                .stack_size(32 * 1024 * 1024)
                .spawn(move || export(Path::new(&dir), amount.try_into()?))?
                .join()
                .map_err(|_| anyhow::anyhow!("worker stopped"))??;
            let out = env.new_object_array(2, "[B", JObject::null())?;
            for (i, bytes) in [tx, policy].iter().enumerate() {
                let array = env.byte_array_from_slice(bytes)?;
                env.set_object_array_element(&out, i.try_into()?, array)?;
            }
            Ok(out.into_raw())
        }));
    match result {
        Ok(Ok(value)) => value,
        _ => {
            let _ = env.throw_new(
                "java/lang/IllegalStateException",
                "Offline k13 export failed",
            );
            std::ptr::null_mut()
        }
    }
}

#[cfg(not(feature="k13-android-profile"))]
fn runtime(dir: &Path) -> Result<AoemCrypto> {
    let (library, checksum) = runtime_pins(dir)?;
    AoemCrypto::open(&library, checksum)
}

fn runtime_pins(dir: &Path) -> Result<(std::path::PathBuf, [u8; 32])> {
    let library = dir.join("libaoem_ffi.so");
    #[cfg(feature="k13-android-profile")]
    let checksum = bytes32(b"d390f78f60708aa66cf46b7b359462af9ab7c12911e6692694bebdba3ae6645c")?;
    #[cfg(not(feature="k13-android-profile"))]
    let checksum = bytes32(b"d76500ec128fd752837b2b6ab1866c4feac435c0567e36414f40f58441f206ce")?;
    let params = dir.join("params/pasta-ipa-k13.params");
    ensure!(
        fs::metadata(&params)?.len() < 1024 * 1024
            && <[u8; 32]>::from(Sha256::digest(fs::read(params)?))
                == bytes32(b"76ebe6b75b5281cb1dcc2eb04888968573758672b521522f62abedf6366bb876")?,
        "invalid parameters"
    );
    Ok((library, checksum))
}

use novovm_sdk_mobile_ffi::jni::objects::JByteArray;
#[no_mangle]
pub extern "system" fn Java_org_novovm_wallet_WalletSdk_verifyK13OfflineProof(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    directory: JString<'_>,
    bytes: JByteArray<'_>,
    policy: JByteArray<'_>,
) -> u8 {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
        ensure!(
            (1..=1048576).contains(&env.get_array_length(&bytes)?)
                && (1..=128).contains(&env.get_array_length(&policy)?),
            "invalid lengths"
        );
        let dir: String = env.get_string(&directory)?.into();
        let bytes = env.convert_byte_array(&bytes)?;
        let policy = env.convert_byte_array(&policy)?;
        #[cfg(feature = "k13-android-profile")]
        { profile::verify(dir, bytes, policy) }
        #[cfg(not(feature = "k13-android-profile"))]
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(move || -> Result<()> {
                let (tx, fee) = decode_check(&bytes, &policy)?;
                let crypto = runtime(Path::new(&dir))?;
                let mut session = crypto.open_nov_payment_verifier()?;
                session.verify_k13_offline(&tx, &fee)?;
                Ok(())
            })?
            .join()
            .map_err(|_| anyhow::anyhow!("worker stopped"))?
    }));
    u8::from(matches!(result, Ok(Ok(()))))
}

fn decode_check<'a>(bytes: &'a [u8], policy: &[u8]) -> Result<(PrivateNovTransactionV1<'a>, PrivateNovFeePolicyV1)> {
    let tx = PrivateNovTransactionV1::decode(bytes, 1048576)?;
    ensure!(
        tx.public.outputs.len() == 3 && tx.encode(1048576)? == bytes,
        "noncanonical transaction"
    );
    let fields = postcard::from_bytes(policy)?;
    ensure!(
        postcard::to_allocvec(&fields)? == policy,
        "noncanonical fee"
    );
    let (vault, rate_bps, round_up, minimum, maximum) = fields;
    let fee = PrivateNovFeePolicyV1 {
        vault,
        rate_bps,
        round_up,
        minimum,
        maximum,
    };
    Ok((tx, fee))
}
