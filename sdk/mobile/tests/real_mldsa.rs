use anyhow::{Context, Result};
use novovm_exec::{pq_signature::AoemMldsaParameterSet, AoemExecFacade, AoemExecOpenOptions};
use novovm_uca_sdk::{
    prepare_device_command, prepare_registration, ApplicationGrantActionV1,
    ApplicationGrantIntentV1, ApplicationGrantSelectorV1, DeviceChallenge, LoginDomain,
    RegistrationRequest, SignedApplicationGrantV1, SignedUcaRegistrationV1,
    APPLICATION_GRANT_NO_EXPIRY,
};

#[test]
#[ignore = "requires an explicitly qualified AOEM runtime"]
fn sdk_builds_real_signed_registration_grant_and_replacement() -> Result<()> {
    let library = std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY")
        .context("set NOVOVM_AOEM_TEST_LIBRARY to a qualified AOEM fixture runtime")?;
    let aoem = AoemExecFacade::open(library, AoemExecOpenOptions::default())?;
    let signer = aoem.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let key = signer.generate_keypair()?;
    let chain_id = 91129655606029;
    let genesis: [u8; 32] = std::env::var("NOVOVM_UCA_TEST_GENESIS")?
        .split_ascii_whitespace()
        .map(|b| u8::from_str_radix(b, 16))
        .collect::<std::result::Result<Vec<_>, _>>()?
        .try_into()
        .map_err(|_| anyhow::anyhow!("expected 32 hex bytes for the original genesis"))?;
    let (mut registration, to_sign) = prepare_registration(
        RegistrationRequest {
            chain_id,
            genesis,
            valid_from_height: 5,
            valid_until_height: 6,
        },
        &key.public_key,
    )?;
    registration.signature = signer.sign(
        &key.public_key,
        &key.expanded_secret_key,
        &to_sign.message,
        to_sign.context,
    )?;
    let decoded = SignedUcaRegistrationV1::decode(&registration.encode()?)?;
    aoem.verify_uca_registration_v1(decoded.clone(), chain_id, genesis, 5)?;

    let mut grant = ApplicationGrantIntentV1 {
        selector: ApplicationGrantSelectorV1 {
            chain_id,
            genesis,
            identity: decoded.intent.identity,
            application: [1; 32],
            service: [2; 32],
            device: [3; 32],
        },
        issuer_key_ref: decoded.intent.primary_key_ref,
        expected_revision: 0,
        valid_from_height: 5,
        valid_until_height: 6,
        action: ApplicationGrantActionV1::Authorize {
            not_before_height: 5,
            expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
        },
    };

    let verifier = aoem.application_grant_verifier_v1()?;
    for replace in [false, true] {
        if replace {
            grant.expected_revision = 1;
            grant = grant.into_device_replacement([4; 32], 0)?;
        }
        let (mut signed, to_sign) = prepare_device_command(grant.clone(), &key.public_key)?;
        signed.signature = signer.sign(
            &key.public_key,
            &key.expanded_secret_key,
            &to_sign.message,
            to_sign.context,
        )?;
        let decoded = SignedApplicationGrantV1::decode(&signed.encode()?)?;
        verifier.verify(decoded.clone())?;
        let mut changed = decoded;
        changed.intent.selector.application = [5; 32];
        assert!(verifier.verify(changed).is_err());
    }
    let challenge = DeviceChallenge {
        grant_id: grant.selector.grant_id()?,
        revision: 2,
        finalized_height: 5,
        state_root: genesis,
        session_binding: [6; 32],
        nonce: [7; 32],
        expires_at_ms: 1_864_000_000_000,
    };
    let legacy = challenge.signing_request(LoginDomain::LegacyNovochat);
    assert_eq!(legacy.context, b"NOVOCHAT/UCA/device-login/v1");
    assert_eq!(legacy.message.len(), 152);
    assert_eq!(&legacy.message[..32], &challenge.grant_id);
    assert_eq!(&legacy.message[32..40], &challenge.revision.to_be_bytes());
    assert_eq!(
        &legacy.message[40..48],
        &challenge.finalized_height.to_be_bytes()
    );
    assert_eq!(&legacy.message[48..80], &challenge.state_root);
    assert_eq!(&legacy.message[80..112], &challenge.session_binding);
    assert_eq!(&legacy.message[112..144], &challenge.nonce);
    assert_eq!(
        &legacy.message[144..],
        &challenge.expires_at_ms.to_be_bytes()
    );
    let signature = signer.sign(
        &key.public_key,
        &key.expanded_secret_key,
        &legacy.message,
        legacy.context,
    )?;
    signer.verify(&key.public_key, &legacy.message, legacy.context, &signature)?;
    let shared = challenge.signing_request(LoginDomain::Novovm);
    assert!(signer
        .verify(&key.public_key, &shared.message, shared.context, &signature)
        .is_err());
    Ok(())
}
