//! Local inspection only. Never enroll, repair, replace or sign on a failed read.
use crate::{native_client::InstalledUcaAuthority, AccountId, UcaIdentityIdV1};
use anyhow::{ensure, Result};
use novovm_protocol::native_query::ApplicationGrantViewV1;

/// Host-local snapshot. Does not authenticate a login challenge or authorize spending.
/// Re-read on a head change. Do not serialize it into an RPC or log.
pub struct ExistingNovochat {
    pub account: AccountId,
    pub height: u64,
    pub state_root: [u8; 32],
    pub network_revision: u64,
    pub chat_revision: u64,
}

/// Use the existing protected host identity, device public key and pinned domain.
/// The wallet must resolve the current asset controller separately, even after
/// an account rebind. Never use the enrollment public key as a spending key.
pub fn review_existing_novochat(
    authority: &mut InstalledUcaAuthority,
    domain: (u64, [u8; 32]),
    identity_number: &str,
    identity: &UcaIdentityIdV1,
    device_public_key: &[u8],
) -> Result<ExistingNovochat> {
    let locator = crate::default_asset_account_locator(identity_number)?;
    let owner = authority.resolve_uca_address(identity_number)?;
    ensure!(
        &owner.identity == identity && owner.position == locator.identity(),
        "existing UCA identity mismatch"
    );
    let chat = crate::novochat_local_device_selector(
        domain.0,
        domain.1,
        identity.clone(),
        device_public_key,
    )?;
    let network = crate::ApplicationGrantSelectorV1::novonet_self_device(
        domain.0,
        domain.1,
        identity.clone(),
        device_public_key,
    );
    let n = authority.read_current_device_grant(network.clone())?;
    let c = authority.read_current_device_grant(chat.clone())?;
    check_grants(&network, &n, &chat, &c)?;
    let default = authority.verify_node_enrollment(
        identity_number,
        device_public_key,
        &locator.to_string(),
    )?;
    ensure!(
        (owner.certified_height, owner.state_root) == (c.height, c.state_root)
            && (default.certified_height, default.state_root) == (c.height, c.state_root),
        "certified head changed during existing UCA inspection"
    );
    ensure!(
        default.position == locator.receiving()
            && default.number == locator.to_string()
            && matches!(default.account, AccountId::Bytes32(_)),
        "invalid default UCA asset account identifier (expected 32 bytes)"
    );
    Ok(ExistingNovochat {
        account: default.account,
        height: c.height,
        state_root: c.state_root,
        network_revision: n.revision,
        chat_revision: c.revision,
    })
}

fn check_grants(
    network: &crate::ApplicationGrantSelectorV1,
    n: &ApplicationGrantViewV1,
    chat: &crate::ApplicationGrantSelectorV1,
    c: &ApplicationGrantViewV1,
) -> Result<()> {
    ensure!(
        n.height > 0
            && (n.height, n.state_root) == (c.height, c.state_root)
            && n.identity_key_ref == c.identity_key_ref
            && n.permits_device_at_observed_height(network, n.revision)
            && c.permits_device_at_observed_height(chat, c.revision),
        "inactive or inconsistent NOVONET and NOVOCHAT authorization"
    );
    Ok(())
}

#[test]
fn both_device_purposes_must_be_current_at_one_head() -> Result<()> {
    use novovm_protocol::native_query::IdentityStatusV1;
    let id =
        UcaIdentityIdV1::new(&format!("uca:{}", "1".repeat(64))).map_err(anyhow::Error::msg)?;
    let device = [3; crate::MLDSA65_PUBLIC_KEY_BYTES];
    let net =
        crate::ApplicationGrantSelectorV1::novonet_self_device(1, [2; 32], id.clone(), &device);
    let chat = crate::novochat_local_device_selector(1, [2; 32], id, &device)?;
    let n = ApplicationGrantViewV1 {
        height: 10,
        state_root: [4; 32],
        revision: 3,
        identity_key_ref: [5; 32],
        issuer_key_ref: [5; 32],
        identity_status: IdentityStatusV1::Active,
        revoked: false,
        not_before_height: 1,
        expires_at_height: 15,
    };
    let c = ApplicationGrantViewV1 { revision: 2, ..n };
    check_grants(&net, &n, &chat, &c)?;
    for invalid in [
        ApplicationGrantViewV1 { revoked: true, ..c },
        ApplicationGrantViewV1 {
            expires_at_height: 9,
            ..c
        },
        ApplicationGrantViewV1 {
            not_before_height: 11,
            ..c
        },
        ApplicationGrantViewV1 {
            state_root: [6; 32],
            ..c
        },
        ApplicationGrantViewV1 { height: 11, ..c },
        ApplicationGrantViewV1 {
            issuer_key_ref: [7; 32],
            identity_key_ref: [7; 32],
            ..c
        },
    ] {
        assert!(check_grants(&net, &n, &chat, &invalid).is_err());
        assert!(check_grants(&net, &invalid, &chat, &c).is_err());
    }
    Ok(())
}
