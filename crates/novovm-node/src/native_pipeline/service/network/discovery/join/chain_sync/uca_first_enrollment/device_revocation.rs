//! Owner-signed NOVONET device revocation against independently certified state.
use super::*;
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_exec::pq_signature::AoemMldsaParameterSet;
use novovm_protocol::{
    native_query::ApplicationGrantViewV1,
    uca_application::{SignedApplicationGrantV1, APPLICATION_CONTEXT_V1, MAX_COMMAND_WINDOW},
};
use novovm_relay::purpose_keys::{read_mldsa_material, PurposeV1};

impl InstalledUcaAuthority {
    /// Refresh the same digest-pinned snapshot used for command signing and verification.
    pub fn sync_novonet_device_state(profile: &Path, profile_sha256: &str) -> Result<()> {
        super::super::super::sync_installed(profile, Some(profile_sha256), true)?;
        Ok(())
    }

    /// Independently read the owned device record, including retained revocations.
    pub fn certified_novonet_device(
        &self,
        number: &str,
        device_public_key: &[u8],
    ) -> Result<(ApplicationGrantSelectorV1, ApplicationGrantViewV1)> {
        ensure!(
            device_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES,
            "invalid NOVONET device public key"
        );
        let position: ProofPositionV2 = number.parse()?;
        ensure!(
            position.proof_index == ProofPositionV2::IDENTITY,
            "expected a UCA identity number"
        );
        let (head, nodes) = self.current_economic_state()?;
        let address = self.read_uca_position(&head, &nodes, position)?;
        let selector = ApplicationGrantSelectorV1::novonet_self_device(
            self.domain.0,
            self.domain.1,
            address.identity,
            device_public_key,
        );
        let grant = read_certified_grant(&head, &nodes, &selector)?;
        Ok((selector, grant))
    }

    /// Build the standard application command with the current owner and revision.
    /// Only the signed wire can leave the caller; custody remains local.
    pub fn sign_novonet_device_revocation(
        &self,
        number: &str,
        device_public_key: &[u8],
        owner_custody: &Path,
    ) -> Result<SignedApplicationGrantV1> {
        let (selector, grant) = self.certified_novonet_device(number, device_public_key)?;
        ensure!(
            !grant.revoked && grant.identity_status == IdentityStatusV1::Active,
            "there is no unrevoked grant owned by an active UCA to revoke"
        );
        let owner = read_mldsa_material(owner_custody, PurposeV1::Identity, self.domain.0)?;
        let owner_ref: [u8; 32] =
            derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &owner.public_key)
                .as_slice()
                .try_into()?;
        ensure!(
            owner_ref == grant.identity_key_ref && owner_ref != selector.device,
            "local identity custody is not the current UCA owner"
        );
        let valid_from_height = grant
            .height
            .checked_add(1)
            .context("UCA height exhausted")?;
        let valid_until_height = valid_from_height
            .checked_add(MAX_COMMAND_WINDOW)
            .context("device command window overflow")?;
        let intent = ApplicationGrantIntentV1 {
            selector,
            issuer_key_ref: owner_ref,
            expected_revision: grant.revision,
            valid_from_height,
            valid_until_height,
            action: ApplicationGrantActionV1::Revoke,
        };
        let signature = self
            .facade
            .mldsa_signer_v1(AoemMldsaParameterSet::MlDsa65)?
            .sign(
                &owner.public_key,
                &owner.expanded_secret_key,
                &intent.signing_bytes()?,
                APPLICATION_CONTEXT_V1,
            )?;
        Ok(SignedApplicationGrantV1 {
            intent,
            public_key: owner.public_key,
            signature,
        })
    }

    /// Authenticate the claimed receipt block and independently verify that
    /// the device's exact next revision is revoked at the certified current head.
    pub fn verify_novonet_device_revocation(
        &self,
        number: &str,
        device_public_key: &[u8],
        height: u64,
        block_hash: [u8; 32],
        state_root: [u8; 32],
        revision: u64,
    ) -> Result<ApplicationGrantViewV1> {
        let historical_height: NonZeroU64 = height.try_into()?;
        let raw_header = self.local_header(historical_height)?;
        let head = self.certified_head(
            self.domain,
            historical_height,
            EvidencePolicy::Historical,
            &raw_header,
        )?;
        ensure!(
            head.point.block_hash == block_hash && head.point.state_root == state_root,
            "device reply differs from the independently certified receipt block"
        );
        let (_, grant) = self.certified_novonet_device(number, device_public_key)?;
        ensure!(
            grant.height >= height && grant.revision == revision && grant.revoked,
            "certified current device state does not contain the requested revocation revision"
        );
        Ok(grant)
    }
}

fn read_certified_grant(
    head: &AcceptedHead,
    nodes: &SnapshotNodes,
    selector: &ApplicationGrantSelectorV1,
) -> Result<ApplicationGrantViewV1> {
    let root = head.point.state_root;
    let height = head.point.height;
    let access = ApplicationGrantAccessV1::new(selector.clone())?;
    let input = OwnedStateInput::capture(nodes, root, access.declarations(), BUDGET)?;
    let observation = access.read_under_rules(&input, root, height, true)?;
    let ApplicationGrantStateV1::Present(grant) = observation.query_state(height)? else {
        anyhow::bail!("selected NOVONET device has no certified grant");
    };
    Ok(grant)
}
