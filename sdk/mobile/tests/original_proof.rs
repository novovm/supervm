//! Replays the public original-chain proof through the shared SDK consumer.
#![cfg(feature = "native-client")]

use anyhow::{Context, Result};
use novovm_uca_sdk::native_client::{InstalledUcaAuthority, UcaAuthorityReviewV1};
use std::{fs, path::PathBuf};

fn input(name: &str) -> Result<PathBuf> {
    Ok(std::env::var_os(name).context(name.to_owned())?.into())
}

#[test]
#[ignore = "requires a pinned original-chain profile, verified header cache and archived proof"]
fn sdk_verifies_original_h4_and_detects_tampering() -> Result<()> {
    let profile = input("NOVOVM_UCA_TEST_PROFILE")?;
    let pin = std::env::var("NOVOVM_UCA_TEST_PROFILE_SHA256")?;
    let state = input("NOVOVM_UCA_TEST_STATE")?;
    let review: UcaAuthorityReviewV1 =
        serde_json::from_slice(&fs::read(input("NOVOVM_UCA_TEST_REVIEW")?)?)?;
    let proof = fs::read(input("NOVOVM_UCA_TEST_PROOF")?)?;

    let mut authority = InstalledUcaAuthority::open_with_state_dir(&profile, &pin, &state)?;
    let actual = authority.verify(&review, &proof)?;
    assert_eq!(actual.height, 4);
    let root = actual.state_root.map(|b| format!("{b:02x}")).join("");
    assert_eq!(
        root,
        "ebfdbec42e4fe339a3a4bacf475000b79a4d4ca6b1284644a5851d273ab3631e"
    );

    let mut tampered = proof;
    let last = tampered.last_mut().context("original proof is empty")?;
    *last ^= 1;
    assert!(authority.verify(&review, &tampered).is_err());
    Ok(())
}
