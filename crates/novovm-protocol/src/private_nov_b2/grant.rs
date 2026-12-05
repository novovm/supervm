//! The account owner publishes an opaque note authorization at a certified parent.
use super::{NovB2Error, Result};
use crate::{
    private_nov::PrivateNovPublicInputsV1,
    uca_spend::{
        spend_key_ref_v1, AssetSpendAuthorityV3, AssetSpendIntentV3, MLDSA65_PUBLIC_KEY_BYTES,
        MLDSA65_SIGNATURE_BYTES,
    },
};
use sha2::{Digest, Sha256};

const TAG: &[u8; 8] = b"NOVB2GR1";
const INTENT_BYTES: usize = 8 + 3 * 8 + 7 * 32;
pub const GRANT_CONTEXT: &[u8] = b"NOVOVM/asset/NOV-approve-delegation/v1";

#[derive(Clone, Copy)]
pub struct GrantIntent {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub anchor_height: u64,
    pub anchor_block: [u8; 32],
    pub anchor_root: [u8; 32],
    pub effect: [u8; 32],
    pub account: [u8; 32],
    pub epoch: u64,
    pub controller: [u8; 32],
    pub commitment: [u8; 32],
}

impl GrantIntent {
    pub fn for_payment(
        public: &PrivateNovPublicInputsV1,
        controller: &AssetSpendIntentV3,
        note: &[u8; 32],
        one_time_key: &[u8; MLDSA65_PUBLIC_KEY_BYTES],
        salt: &[u8; 32],
    ) -> Result<Self> {
        if controller.authority != AssetSpendAuthorityV3::Controller
            || controller.chain_id != public.chain_id
            || controller.genesis != public.genesis
        {
            return Err(NovB2Error::Grant);
        }
        let one_time_ref = spend_key_ref_v1(one_time_key).map_err(|_| NovB2Error::Key)?;
        let commitment = super::grant_commitment(controller, note, &one_time_ref, salt)?;
        let result = Self {
            chain_id: public.chain_id,
            genesis: public.genesis,
            anchor_height: public.anchor_height,
            anchor_block: public.anchor_block_hash,
            anchor_root: public.anchor_state_root,
            effect: public.effect_contract,
            account: controller
                .payer
                .as_slice()
                .try_into()
                .map_err(|_| NovB2Error::Grant)?,
            epoch: controller.authorization_epoch,
            controller: controller.spend_key_ref,
            commitment,
        };
        result.signing_bytes()?;
        Ok(result)
    }
    pub fn signing_bytes(&self) -> Result<[u8; INTENT_BYTES]> {
        if self.chain_id == 0
            || self.epoch == 0
            || [
                self.genesis,
                self.anchor_block,
                self.anchor_root,
                self.effect,
                self.account,
                self.controller,
                self.commitment,
            ]
            .contains(&[0; 32])
        {
            return Err(NovB2Error::Grant);
        }
        let mut bytes = Vec::with_capacity(INTENT_BYTES);
        bytes.extend(TAG);
        bytes.extend(self.chain_id.to_be_bytes());
        bytes.extend(self.genesis);
        bytes.extend(self.anchor_height.to_be_bytes());
        bytes.extend(self.anchor_block);
        bytes.extend(self.anchor_root);
        bytes.extend(self.effect);
        bytes.extend(self.account);
        bytes.extend(self.epoch.to_be_bytes());
        bytes.extend(self.controller);
        bytes.extend(self.commitment);
        Ok(bytes.try_into().expect("fixed B2 grant statement width"))
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let bytes = bytes.strip_prefix(TAG).ok_or(NovB2Error::Grant)?;
        let mut bytes = bytes;
        fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N]> {
            let (head, tail) = bytes.split_at_checked(N).ok_or(NovB2Error::Grant)?;
            *bytes = tail;
            Ok(head.try_into().expect("fixed B2 grant field width"))
        }
        let result = Self {
            chain_id: u64::from_be_bytes(take(&mut bytes)?),
            genesis: take(&mut bytes)?,
            anchor_height: u64::from_be_bytes(take(&mut bytes)?),
            anchor_block: take(&mut bytes)?,
            anchor_root: take(&mut bytes)?,
            effect: take(&mut bytes)?,
            account: take(&mut bytes)?,
            epoch: u64::from_be_bytes(take(&mut bytes)?),
            controller: take(&mut bytes)?,
            commitment: take(&mut bytes)?,
        };
        result.signing_bytes()?;
        Ok(result)
    }

    pub fn state_entry(&self) -> (Vec<u8>, [u8; 32]) {
        state_entry(
            self.chain_id,
            &self.genesis,
            &self.account,
            self.epoch,
            &self.controller,
            &self.commitment,
        )
    }
}

pub struct SignedGrant<'a> {
    pub intent: GrantIntent,
    pub public_key: &'a [u8; MLDSA65_PUBLIC_KEY_BYTES],
    pub signature: &'a [u8; MLDSA65_SIGNATURE_BYTES],
}

impl<'a> SignedGrant<'a> {
    pub fn has_wire_tag(bytes: &[u8]) -> bool {
        bytes.starts_with(TAG)
    }

    pub fn decode(bytes: &'a [u8], max_bytes: usize) -> Result<Self> {
        if bytes.len() > max_bytes
            || bytes.len() != INTENT_BYTES + MLDSA65_PUBLIC_KEY_BYTES + MLDSA65_SIGNATURE_BYTES
        {
            return Err(NovB2Error::Grant);
        }
        let (intent, body) = bytes.split_at(INTENT_BYTES);
        let (key, signature) = body.split_at(MLDSA65_PUBLIC_KEY_BYTES);
        let signed = Self {
            intent: GrantIntent::decode(intent)?,
            public_key: key.try_into().expect("fixed controller key"),
            signature: signature.try_into().expect("fixed controller signature"),
        };
        signed.signing_bytes()?;
        Ok(signed)
    }

    pub fn signing_bytes(&self) -> Result<[u8; INTENT_BYTES]> {
        if spend_key_ref_v1(self.public_key).map_err(|_| NovB2Error::Key)? != self.intent.controller
        {
            return Err(NovB2Error::Key);
        }
        self.intent.signing_bytes()
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        Ok([
            self.signing_bytes()?.as_slice(),
            self.public_key,
            self.signature,
        ]
        .concat())
    }
}

pub(super) fn state_entry(
    chain_id: u64,
    genesis: &[u8; 32],
    account: &[u8],
    epoch: u64,
    controller: &[u8; 32],
    commitment: &[u8; 32],
) -> (Vec<u8>, [u8; 32]) {
    let key = [
        b"novovm/asset/private-note-delegation/v1/".as_slice(),
        commitment,
    ]
    .concat();
    let value = Sha256::new()
        .chain_update(b"NOVOVM/asset/NOV-note-grant-issuer/v1\0")
        .chain_update(chain_id.to_be_bytes())
        .chain_update(genesis)
        .chain_update((account.len() as u64).to_be_bytes())
        .chain_update(account)
        .chain_update(epoch.to_be_bytes())
        .chain_update(controller)
        .chain_update(&key)
        .finalize()
        .into();
    (key, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grant_wire_binds_controller_and_certified_parent() -> Result<()> {
        let key = [7; MLDSA65_PUBLIC_KEY_BYTES];
        let signature = [9; MLDSA65_SIGNATURE_BYTES];
        let mut intent = GrantIntent {
            chain_id: 21,
            genesis: [1; 32],
            anchor_height: 17,
            anchor_block: [2; 32],
            anchor_root: [3; 32],
            effect: [4; 32],
            account: [5; 32],
            epoch: 11,
            controller: spend_key_ref_v1(&key).map_err(|_| NovB2Error::Key)?,
            commitment: [6; 32],
        };
        let signed = SignedGrant {
            intent,
            public_key: &key,
            signature: &signature,
        };
        let mut frame = signed.encode()?;
        let decoded = SignedGrant::decode(&frame, frame.len())?;
        assert_eq!(decoded.signing_bytes()?, signed.signing_bytes()?);
        assert_eq!(decoded.intent.state_entry(), intent.state_entry());
        assert!(SignedGrant::decode(&frame, frame.len() - 1).is_err());
        frame[INTENT_BYTES] ^= 1;
        assert!(matches!(
            SignedGrant::decode(&frame, frame.len()),
            Err(NovB2Error::Key)
        ));
        intent.anchor_root[0] ^= 1;
        assert_ne!(intent.signing_bytes()?, signed.signing_bytes()?);
        assert_eq!(intent.state_entry(), signed.intent.state_entry());
        intent.epoch += 1;
        assert_ne!(intent.state_entry().1, signed.intent.state_entry().1);
        Ok(())
    }
}
