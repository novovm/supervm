//! Permanent public UCA numbers in the original finalized state tree.
use super::uca_state_domain::{domain, valid_id};
use anyhow::{ensure, Result};

pub use novovm_protocol::uca_registration::{ORDINARY_UCA_NUMBER_MAX, ORDINARY_UCA_NUMBER_MIN};

pub fn identity_number_key(chain: u64, genesis: &[u8; 32], identity: &str) -> Result<Vec<u8>> {
    valid_id(identity)?;
    let mut key = domain(chain, genesis, b"/uca-number/v1/identity/")?;
    key.push(u8::try_from(identity.len())?);
    key.extend_from_slice(identity.as_bytes());
    Ok(key)
}

pub fn number_identity_key(chain: u64, genesis: &[u8; 32], number: u64) -> Result<Vec<u8>> {
    ensure!(
        (ORDINARY_UCA_NUMBER_MIN..=ORDINARY_UCA_NUMBER_MAX).contains(&number),
        "outside ordinary UCA number range"
    );
    let mut key = domain(chain, genesis, b"/uca-number/v1/number/")?;
    key.extend_from_slice(&number.to_be_bytes());
    Ok(key)
}

pub(super) fn next_key(chain: u64, genesis: &[u8; 32]) -> Result<Vec<u8>> {
    domain(chain, genesis, b"/uca-number/v1/next")
}
