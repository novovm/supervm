//! Local-only witness. The only public result is the canonical payment and fee digest.
use fips204::{
    ml_dsa_65,
    traits::{SerDes, Verifier},
};
use novovm_protocol::{
    native_query::AccountId,
    private_nov::*,
    uca_spend::{spend_key_ref_v1, AssetSpendAuthorityV3, AssetSpendIntentV3, NATIVE_NOV_ASSET},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod delegated;

pub type Hash = [u8; 32];
// The guest reads one local frame. No consensus batch or throughput limit.
pub const MAX_WITNESS_BYTES: usize = 16 * 1024 * 1024;
pub type Branch = (u8, Hash);

#[derive(Serialize, Deserialize)]
pub struct Note {
    pub owner: AccountId,
    pub amount: u128,
    pub blind: Hash,
    pub nullifier_commitment: Hash,
    pub ciphertext: Vec<u8>,
}

impl Note {
    fn opening(&self) -> PrivateNovNoteOpeningV2 {
        PrivateNovNoteOpeningV2 {
            owner: self.owner.clone(),
            amount: self.amount,
            blinding: self.blind,
            nullifier_key_commitment: self.nullifier_commitment,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Witness {
    pub intent: Vec<u8>,
    pub key: Vec<u8>,
    pub signature: Vec<u8>,
    pub height: u64,
    pub block: Hash,
    pub root: Hash,
    pub effect: Hash,
    pub inputs: Vec<Note>,
    pub outputs: Vec<Note>,
    pub seeds: Vec<Hash>,
    pub note_paths: Vec<Vec<Branch>>,
    pub controller_length_path: Vec<Branch>,
    pub controller_page_path: Vec<Branch>,
    pub recovery_key: Option<Hash>,
    pub recipient_index: u8,
    pub fee_indices: Vec<u8>,
    pub vault: Hash,
    pub rate_bps: u16,
    pub round_up: bool,
    pub minimum: u128,
    pub maximum: u128,
}

// Root-to-leaf path in the node's compressed Patricia tree. Reconstruct every
// prefix and direction from the requested key, never from host-supplied flags.
fn member(root: Hash, key: &[u8], value: &[u8], path: &[Branch]) -> bool {
    if key.is_empty()
        || key.len() > 256
        || value.len() > 256
        || path.len() > 256
        || path.windows(2).any(|p| p[0].0 >= p[1].0)
    {
        return false;
    }
    let key: Hash = Sha256::new()
        .chain_update(b"novovm-state-patricia-v1:key\0")
        .chain_update((key.len() as u64).to_be_bytes())
        .chain_update(key)
        .finalize()
        .into();
    let node = || Sha256::new().chain_update(b"novovm-state-patricia-v1:node\0");
    let mut current: Hash = node()
        .chain_update([1])
        .chain_update(key)
        .chain_update((value.len() as u16).to_be_bytes())
        .chain_update(value)
        .finalize()
        .into();
    for &(bit, sibling) in path.iter().rev() {
        let byte = usize::from(bit / 8);
        let mut prefix = key;
        prefix[byte] &= !(0xff >> (bit % 8));
        prefix[byte + 1..].fill(0);
        let (left, right) = if key[byte] & (0x80 >> (bit % 8)) == 0 {
            (current, sibling)
        } else {
            (sibling, current)
        };
        current = node()
            .chain_update([2])
            .chain_update(u16::from(bit).to_be_bytes())
            .chain_update(prefix)
            .chain_update(left)
            .chain_update(right)
            .finalize()
            .into();
    }
    current == root
}

pub fn journal(
    public: &PrivateNovPublicInputsV1,
    fee: &PrivateNovFeePolicyV1,
) -> Result<[u8; 64], &'static str> {
    let mut out = [0; 64];
    out[..32].copy_from_slice(&public.digest().map_err(|_| "public payment")?);
    out[32..].copy_from_slice(
        &fee.digest(public.chain_id, &public.genesis, &public.effect_contract)
            .map_err(|_| "fee policy")?,
    );
    Ok(out)
}

pub fn check(bytes: &[u8]) -> Result<[u8; 64], &'static str> {
    if bytes.len() > MAX_WITNESS_BYTES {
        return Err("frame size");
    }
    let (w, rest): (Witness, _) = postcard::take_from_bytes(bytes).map_err(|_| "frame")?;
    if !rest.is_empty() {
        return Err("trailing data");
    }
    w.verify()
}

impl Witness {
    pub fn verify(&self) -> Result<[u8; 64], &'static str> {
        let (intent, public, fee) = self.relation(|_, _| Ok(()))?;
        if spend_key_ref_v1(&self.key).map_err(|_| "key reference")? != intent.spend_key_ref {
            return Err("controller key mismatch");
        }
        verify_signature(
            &self.key,
            &self.signature,
            &public
                .private_signing_bytes(&intent)
                .map_err(|_| "invalid signed payment")?,
            PRIVATE_NOV_SPEND_CONTEXT_V1,
        )?;
        journal(&public, &fee)
    }

    fn relation(
        &self,
        check_authority: impl FnOnce(
            &AssetSpendIntentV3,
            &[PrivateNovNoteWitnessV1<'_>],
        ) -> Result<(), &'static str>,
    ) -> Result<
        (
            AssetSpendIntentV3,
            PrivateNovPublicInputsV1,
            PrivateNovFeePolicyV1,
        ),
        &'static str,
    > {
        let intent =
            AssetSpendIntentV3::decode_signing_bytes(&self.intent).map_err(|_| "intent")?;
        if intent.authority != AssetSpendAuthorityV3::Controller
            || intent.asset != NATIVE_NOV_ASSET
            || self
                .recovery_key
                .is_some_and(|x| x == [0; 32] || x == intent.spend_key_ref)
            || intent.authorization_epoch == 0
        {
            return Err("controller");
        }
        let chain = intent.chain_id;
        let genesis = intent.genesis;
        let prefix = [
            b"novovm/asset-spend-state/v2/".as_slice(),
            &chain.to_be_bytes(),
            &genesis,
            b"/account/",
            &[intent.payer.len() as u8],
            &intent.payer,
        ]
        .concat();
        // Canonical postcard field order of the one-page AssetAccountAuthorityV2.
        let page = postcard::to_allocvec(&(
            &intent.payer,
            NATIVE_NOV_ASSET,
            true,
            intent.authorization_epoch,
            intent.spend_key_ref,
            self.recovery_key,
        ))
        .map_err(|_| "controller encoding")?;
        if !member(
            self.root,
            &[prefix.as_slice(), b"/len"].concat(),
            &(page.len() as u32).to_le_bytes(),
            &self.controller_length_path,
        ) || !member(
            self.root,
            &[prefix.as_slice(), b"/page/\0\0"].concat(),
            &page,
            &self.controller_page_path,
        ) {
            return Err("controller membership");
        }
        if self.inputs.is_empty()
            || self.inputs.len() > 32
            || self.outputs.is_empty()
            || self.outputs.len() > 16
            || self.inputs.len() != self.note_paths.len()
            || self.inputs.len() != self.seeds.len()
        {
            return Err("note count");
        }
        let openings: Vec<_> = self
            .inputs
            .iter()
            .chain(&self.outputs)
            .map(Note::opening)
            .collect();
        let notes: Vec<_> = self
            .inputs
            .iter()
            .chain(&self.outputs)
            .zip(&openings)
            .map(|(note, opening)| {
                Ok(PrivateNovNoteWitnessV1 {
                    opening,
                    output: opening
                        .output(chain, &genesis, &note.ciphertext)
                        .map_err(|_| "opening")?,
                    recovery_ciphertext: &note.ciphertext,
                })
            })
            .collect::<Result<_, &'static str>>()?;
        let (consumed, produced) = notes.split_at(self.inputs.len());
        let mut keys = Vec::new();
        let mut nullifiers = Vec::new();
        for ((note, seed), path) in consumed.iter().zip(&self.seeds).zip(&self.note_paths) {
            let state_key =
                private_note_state_key_v1(chain, &genesis, &note.output.note_commitment)
                    .map_err(|_| "state key")?;
            if !member(
                self.root,
                &state_key,
                &note.output.recovery_ciphertext_digest,
                path,
            ) {
                return Err("note membership");
            }
            let key = private_nov_nullifier_key_v1(chain, &genesis, &note.opening.owner, seed)
                .map_err(|_| "seed")?;
            nullifiers.push(private_nov_note_nullifier_v1(
                chain,
                &genesis,
                &note.output,
                &key,
            ));
            keys.push(key);
        }
        check_authority(&intent, consumed)?;
        let keys: Vec<_> = keys.iter().collect();
        let fee_outputs: Vec<_> = self
            .fee_indices
            .iter()
            .map(|&i| {
                let index = usize::from(i);
                let note = produced.get(index).ok_or("fee index")?;
                Ok(PrivateNovFeeOutputV1 {
                    index,
                    recipient: &note.opening.owner,
                    amount: note.opening.amount,
                })
            })
            .collect::<Result<_, &'static str>>()?;
        let public = PrivateNovPublicInputsV1 {
            chain_id: chain,
            genesis,
            anchor_height: self.height,
            anchor_block_hash: self.block,
            anchor_state_root: self.root,
            effect_contract: self.effect,
            nullifiers,
            outputs: produced.iter().map(|n| n.output).collect(),
        };
        let fee = PrivateNovFeePolicyV1 {
            vault: self.vault,
            rate_bps: self.rate_bps,
            round_up: self.round_up,
            minimum: self.minimum,
            maximum: self.maximum,
        };
        fee.check_allocations(intent.amount, &fee_outputs)
            .map_err(|_| "fee allocations")?;
        let payment = PrivateNovPaymentWitnessV1 {
            consumed,
            produced,
            input_nullifier_keys: &keys,
            recipient_index: usize::from(self.recipient_index),
            fee_outputs: &fee_outputs,
        };
        public
            .checked_private_signing_bytes(&intent, &payment)
            .map_err(|_| "payment relation")?;
        Ok((intent, public, fee))
    }
}

fn verify_signature(
    key: &[u8],
    signature: &[u8],
    message: &[u8],
    context: &[u8],
) -> Result<(), &'static str> {
    let pk = ml_dsa_65::PublicKey::try_from_bytes(key.try_into().map_err(|_| "key width")?)?;
    if !pk.verify(
        message,
        signature.try_into().map_err(|_| "signature width")?,
        context,
    ) {
        return Err("invalid ML-DSA-65 spend");
    }
    Ok(())
}
