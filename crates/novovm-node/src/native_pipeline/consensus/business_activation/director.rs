//! A UCA signature releases one immutable upgrade. Validator acknowledgements
//! also bind the exact local finalized parent and cannot move between releases.
use super::{
    BusinessActivation, BusinessActivationConfig, ValidatorSet, VerifiedBusinessActivation,
    B2_CAPACITY_VERSION,
};
use anyhow::{ensure, Context, Result};
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_protocol::{
    network_upgrade::{NetworkUpgrade, ReleaseTarget},
    nov_network,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectorRelease {
    pub upgrade: NetworkUpgrade,
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
}

impl DirectorRelease {
    pub fn target(&self) -> Result<&ReleaseTarget> {
        ensure!(
            cfg!(target_arch = "x86_64"),
            "unsupported node architecture"
        );
        if cfg!(target_os = "windows") {
            Ok(&self.upgrade.windows)
        } else if cfg!(target_os = "linux") {
            Ok(&self.upgrade.linux)
        } else {
            anyhow::bail!("unsupported node platform")
        }
    }
}

impl BusinessActivationConfig {
    pub(crate) fn verify(&self, set: &ValidatorSet) -> Result<VerifiedBusinessActivation> {
        let release = verify(&self.activation, self.director_release.as_ref(), set)?;
        VerifiedBusinessActivation::verify_for_release(
            self.activation,
            &self.approvals,
            set,
            release,
        )
    }

    // Only the voter runs a node binary. The offline reviewer and wallet
    // check the same release signature, but are not that binary.
    pub(crate) fn check_node_image(&self) -> Result<()> {
        if self.activation.next.semantic_version >= B2_CAPACITY_VERSION {
            let target = self
                .director_release
                .as_ref()
                .context("missing UCA upgrade")?
                .target()?;
            let mut file = std::fs::File::open(std::env::current_exe()?)?;
            let mut hash = Sha256::new();
            std::io::copy(&mut file, &mut hash)?;
            ensure!(
                <[u8; 32]>::from(hash.finalize()) == target.node_sha256,
                "node differs from signed upgrade"
            );
        }
        Ok(())
    }
}

pub(super) fn verify(
    subject: &BusinessActivation,
    release: Option<&DirectorRelease>,
    set: &ValidatorSet,
) -> Result<Option<[u8; 32]>> {
    if subject.next.semantic_version < B2_CAPACITY_VERSION {
        ensure!(release.is_none(), "unexpected upgrade on historical rules");
        return Ok(None);
    }
    let release = release.context("missing technical director UCA signature")?;
    let plan = &release.upgrade;
    let ctx = subject.context;
    ensure!(
        ctx.chain_id == nov_network::CHAIN_ID
            && ctx.genesis_config_commitment == nov_network::GENESIS
            && ctx.protocol_commitment == nov_network::PROTOCOL
            && plan.previous == subject.previous.semantic_version
            && plan.next == subject.next.semantic_version
            && plan.rules_sha256 == subject.upgrade_rules_digest()?,
        "upgrade differs from the local network or rule transition"
    );
    let director = nov_network::TECHNICAL_DIRECTOR_KEY_REF;
    let reference =
        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &release.public_key);
    ensure!(
        reference.as_slice() == director,
        "unauthorized upgrade issuer"
    );
    let message = plan
        .signing_bytes(&director)
        .context("incomplete upgrade")?;
    BusinessActivation::verify_issuer(set, &release.public_key, &message, &release.signature)?;
    Ok(Some(Sha256::digest(message).into()))
}
