use super::*;
use novovm_exec::windows_custody::{protect, unprotect, MAX_PROTECTED_BYTES};
use novovm_relay::{
    purpose_keys::{generate_mldsa, load_mldsa, PurposeKeyMaterialV3, PurposeV1},
    windows_owner_files as files,
};
use novovm_wallet::NovNoteViewingKeyV1;
use std::path::Path;
use zeroize::Zeroizing;

const ROLES: [PurposeV1; 3] = [
    PurposeV1::Identity,
    PurposeV1::Transport,
    PurposeV1::AssetManagement,
];
pub(super) const DIR: &str = "NOVOVM_H2_NEW_WINDOWS_WALLET";

pub(super) fn save(
    dir: &Path,
    chain: u64,
    crypto: &MldsaRuntime,
    keys: [&MldsaKeyPair; 3],
    view: &NovNoteViewingKeyV1,
) -> Result<()> {
    files::check_path(dir)?;
    fs::create_dir(dir)?;
    for (purpose, key) in ROLES.into_iter().zip(keys) {
        generate_mldsa(
            &dir.join(format!("{purpose:?}.sealed")),
            purpose,
            chain,
            || PurposeKeyMaterialV3::new(key.public_key.clone(), key.expanded_secret_key.clone()),
            |pk, sk, msg| {
                crypto.sign(pk, sk, msg, purpose.pair_context())?;
                Ok(())
            },
        )?;
    }
    files::create(
        &dir.join("view.sealed"),
        &protect(view.protected_seed().as_ref())?,
    )?;
    ensure!(
        load_view(dir)?.public_key() == view.public_key(),
        "view readback"
    );
    Ok(())
}

// Separate operator custody, never placed in the applicant's wallet or
// exported. The approved initialization already contains the public grant.
// These local inputs cannot authorize a head or replace the four stores.
#[cfg(feature = "isolated-classic-reward")]
pub(super) fn retain_domain(
    wallet: &Path,
    configs: &[ResidentConfig],
    parent: &ParentPoint,
    economic_pin: [u8; 32],
    treasury: &NovNoteViewingKeyV1,
) -> Result<()> {
    ensure!(
        configs.len() == 4 && parent.height == 1,
        "expected four validators at H1"
    );
    let dir = wallet.with_extension("operator");
    files::check_path(&dir)?;
    fs::create_dir(&dir)?;
    let first = &configs[0];
    let init = first
        .uca_initialization
        .as_ref()
        .context("missing isolated initialization")?;
    let pair = init
        .qualification_pair
        .as_ref()
        .context("missing private initialization")?;
    ensure!(
        pair.treasury_view.viewing_public == treasury.public_key(),
        "wrong operator view"
    );
    let paths = configs
        .iter()
        .map(|c| {
            (
                &c.database,
                &c.signing_key_file,
                &c.transport_key_file,
                &c.novonet_config_file,
            )
        })
        .collect::<Vec<_>>();
    let data = Zeroizing::new(serde_json::to_vec(&(
        &first.genesis,
        init,
        parent,
        economic_pin,
        paths,
    ))?);
    let context = dir.join("initialization.sealed");
    files::create(&context, &protect(&data)?)?;
    let reopened = unprotect(&files::read_bounded(&context, MAX_PROTECTED_BYTES)?)?;
    ensure!(
        reopened.as_slice() == data.as_slice(),
        "operator context readback"
    );
    files::create(
        &dir.join("view.sealed"),
        &protect(treasury.protected_seed().as_ref())?,
    )?;
    ensure!(
        load_view(&dir)?.public_key() == pair.treasury_view.viewing_public,
        "operator view readback"
    );
    println!(
        "Isolated operator context sealed before H2; context_sha256={:x}",
        Sha256::digest(&data)
    );
    Ok(())
}

fn load_view(dir: &Path) -> Result<NovNoteViewingKeyV1> {
    let raw = unprotect(&files::read_bounded(
        &dir.join("view.sealed"),
        MAX_PROTECTED_BYTES,
    )?)?;
    ensure!(raw.len() == 32, "view length");
    let mut seed = Zeroizing::new([0u8; 32]);
    seed.copy_from_slice(&raw);
    NovNoteViewingKeyV1::restore(seed)
}

// Only the authenticated H2 recovery input and public key fingerprints, never the opening.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Check {
    pub chain: u64,
    pub genesis: [u8; 32],
    pub account: Vec<u8>,
    pub keys: [[u8; 32]; 3],
    pub commitment: [u8; 32],
    pub digest: [u8; 32],
    pub ciphertext: Vec<u8>,
    #[serde(default)]
    pub destination_packet: Option<[u8; 32]>,
    #[serde(default)]
    pub destination_keys: Option<[[u8; 32]; 2]>,
    #[serde(default)]
    pub certified_recipient: Option<[u8; 32]>,
}

impl Check {
    pub(super) fn reopen(&self, dir: &Path) -> Result<()> {
        let bytes = Zeroizing::new(serde_json::to_vec(self)?);
        let expected = format!("{:x}", Sha256::digest(&bytes));
        files::create(&dir.join("reward.sealed"), &protect(&bytes)?)?;
        #[cfg(feature = "isolated-classic-reward")]
        files::create(
            &dir.join("expected.sha256.sealed"),
            &protect(expected.as_bytes())?,
        )?;
        let name = format!(
            "{}::restore_isolated_h2_wallet",
            module_path!().split_once("::").context("test module")?.1
        );
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &name, "--ignored", "--nocapture"])
            .env(DIR, dir)
            .env("NOVOVM_H2_EXPECTED", &expected)
            .output()?;
        ensure!(
            child.status.success()
                && String::from_utf8_lossy(&child.stdout)
                    .lines()
                    .any(|s| s == "cold wallet verified 49000000000 atoms"),
            "wallet child verification failed: {}",
            child.status
        );
        #[cfg(feature = "isolated-classic-reward")]
        println!("NOVOVM_H2_EXPECTED={expected}");
        println!("Separate Windows process reopened all three purpose keys and recovered 49000000000 atoms from authenticated H2");
        Ok(())
    }
}

use novovm_protocol::native_query::AccountId;
struct Restored {
    owner: AoemExecFacade,
    check: Check,
    account: AccountId,
    controller: [u8; 32],
    view: NovNoteViewingKeyV1,
}

pub(super) fn open_certified_recipient(
    owner: &AoemExecFacade,
    dir: &Path,
    raw: &[u8],
    chain: u64,
    genesis: [u8; 32],
) -> Result<()> {
    let body = novovm_protocol::native_economics::reward::packet::decode(raw)?;
    let recipient = body
        .recipient
        .as_ref()
        .context("missing certified Classic recipient")?;
    let spend = reopen_classic_key(dir, "classic-spend.sealed")?;
    let viewing = reopen_classic_key(dir, "classic-view.sealed")?;
    owner.check_classic_issuance(
        &spend,
        &viewing,
        crate::native_pipeline::business::nov_privacy::spend_domain(chain, genesis),
        Sha256::digest(raw).into(),
        recipient.output_index,
        recipient,
    )
}

fn reopen_classic_key(dir: &Path, name: &str) -> Result<Zeroizing<[u8; 32]>> {
    let bytes = unprotect(&files::read_bounded(&dir.join(name), MAX_PROTECTED_BYTES)?)?;
    ensure!(bytes.len() == 32, "wrong Classic key size");
    let mut key = Zeroizing::new([0; 32]);
    key.copy_from_slice(&bytes);
    Ok(key)
}

fn reopen_wallet() -> Result<Restored> {
    let dir = std::path::PathBuf::from(std::env::var_os(DIR).context("wallet")?);
    let bytes = unprotect(&files::read_bounded(
        &dir.join("reward.sealed"),
        MAX_PROTECTED_BYTES,
    )?)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == std::env::var("NOVOVM_H2_EXPECTED")?,
        "wrong H2"
    );
    let check: Check = serde_json::from_slice(&bytes)?;
    let path =
        std::path::PathBuf::from(std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("library")?);
    ensure!(
        format!("{:X}", Sha256::digest(fs::read(&path)?))
            == std::env::var("NOVOVM_AOEM_TEST_SHA256")?,
        "runtime pin"
    );
    let owner = AoemExecFacade::open(&path, AoemExecOpenOptions::default())?;
    let crypto = owner.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
    let mut controller = None;
    for (purpose, expected) in ROLES.into_iter().zip(check.keys) {
        let key = load_mldsa(
            &dir.join(format!("{purpose:?}.sealed")),
            purpose,
            check.chain,
            |pk, sk, msg| {
                ensure!(Sha256::digest(pk)[..] == expected, "wrong key");
                crypto.sign(pk, sk, msg, purpose.pair_context())?;
                Ok(())
            },
        )?;
        if purpose == PurposeV1::AssetManagement {
            controller = Some(novovm_protocol::uca_spend::spend_key_ref_v1(
                &key.public_key,
            )?);
        }
    }
    use novovm_protocol::private_nov::PrivateNovOutputV1;
    let account = match check.account.len() {
        20 => AccountId::Bytes20(check.account.as_slice().try_into()?),
        32 => AccountId::Bytes32(check.account.as_slice().try_into()?),
        _ => anyhow::bail!("account length"),
    };
    let view = load_view(&dir)?;
    let note = novovm_wallet::recover_private_note(
        check.chain,
        &check.genesis,
        &account,
        &view,
        &PrivateNovOutputV1 {
            note_commitment: check.commitment,
            recovery_ciphertext_digest: check.digest,
        },
        &check.ciphertext,
    )?;
    ensure!(
        note.amount == 49 * novovm_protocol::native_economics::NOV_ATOMS_PER_NOV,
        "reward amount"
    );
    ensure!(
        note.nullifier_key_commitment
            == view.nullifier_key_commitment(check.chain, &check.genesis, &account)?,
        "wrong nullifier authority"
    );
    let controller = controller.context("asset key")?;
    ensure!(
        check.destination_packet.is_some()
            == std::env::var_os("NOVOVM_H2_CHECK_CLASSIC_DESTINATION").is_some(),
        "destination check scope mismatch"
    );
    if let Some(pin) = check.destination_packet {
        let spend = reopen_classic_key(&dir, "classic-spend.sealed")?;
        let viewing = reopen_classic_key(&dir, "classic-view.sealed")?;
        let output = PrivateNovOutputV1 {
            note_commitment: check.commitment,
            recovery_ciphertext_digest: check.digest,
        };
        let verify = |digest: &[u8; 32], keys: (&Zeroizing<[u8; 32]>, &Zeroizing<[u8; 32]>)| {
            novovm_wallet::enrollment_reward::classic::reopen_first_destination_windows(
                &owner,
                &dir.join("enrollment.sealed"),
                digest,
                &controller,
                &output,
                keys,
            )
        };
        verify(&pin, (&spend, &viewing))?;
        if let Some(expected) = check.destination_keys {
            let actual = owner.classic_destination(&spend, &viewing)?;
            ensure!(
                [actual.public_view_key, actual.public_spend_key] == expected,
                "protected keys differ from finalized recipient"
            );
        } else {
            ensure!(
                !cfg!(feature = "isolated-classic-reward"),
                "missing finalized recipient"
            );
        }
        let mut other = pin;
        other[0] ^= 1;
        ensure!(
            verify(&other, (&spend, &viewing)).is_err(),
            "wrong finalized packet accepted"
        );
        ensure!(
            verify(&pin, (&viewing, &spend)).is_err(),
            "swapped destination keys accepted"
        );
    }
    Ok(Restored {
        owner,
        check,
        account,
        controller,
        view,
    })
}

#[test]
#[ignore = "requires the isolated Windows H2 wallet and parent-pinned recovery input"]
fn restore_isolated_h2_wallet() -> Result<()> {
    reopen_wallet()?;
    println!("cold wallet verified 49000000000 atoms");
    Ok(())
}

#[test]
#[ignore = "requires detached consecutive enrollment stores and both independently pinned roots"]
fn check_cold_consecutive_sources() -> Result<()> {
    use crate::native_pipeline::persistence::{DetachedCandidateArchive, StorageDomain};
    use novovm_protocol::native_economics::reward::packet;
    let path =
        std::path::PathBuf::from(std::env::var_os("NOVOVM_H2_DETACHED_STORES").context("stores")?);
    files::check_path(&path)?;
    let pin = |name| -> Result<[u8; 32]> { Ok(serde_json::from_str(&std::env::var(name)?)?) };
    let h2 = pin("NOVOVM_H2_CERTIFIED_ROOT")?;
    let h3 = pin("NOVOVM_H3_CERTIFIED_ROOT")?;
    let domain = StorageDomain {
        chain_id: 781,
        genesis_config_commitment: pin("NOVOVM_TEST_GENESIS_COMMITMENT")?,
        protocol_commitment:
            crate::native_pipeline::service::config::phone_recovery_genesis_protocol_commitment(),
    };
    for index in 0..4 {
        let db =
            DetachedCandidateArchive::open(&path.join(format!("node-{index}.rocksdb")), domain)?;
        let first = db.isolated_reward_at(2, h2)?;
        let second = db.isolated_reward_at(3, h3)?;
        ensure!(second.parent_state_root() == h2, "unrelated isolated heads");
        let ([old], [raw]) = (first.raw_transactions(), second.raw_transactions()) else {
            anyhow::bail!("expected one enrollment per isolated height")
        };
        let packet = packet::decode(raw)?;
        ensure!(
            packet.context.parent == h2
                && packet::decode(old)?.context.parent == first.parent_state_root(),
            "wrong archived parent"
        );
        let issued = check_consecutive_sources(
            &db,
            (3, h3),
            domain.chain_id,
            domain.genesis_config_commitment,
            packet.claims[0].account,
            packet.claims[1].account,
            old,
            raw,
        )?;
        assert_eq!(issued.output, packet.outputs[0]);
        println!("store {index}: verified H2 and H3 sources after cold reopen");
    }
    Ok(())
}

// Read the original stores only at the separately retained certified root.
// Never infer a latest head or a spend authorization from the wallet record.
#[test]
#[ignore = "requires the detached four-store Windows H2 and its independently pinned root"]
fn check_isolated_h2_spend_paths() -> Result<()> {
    use crate::native_pipeline::{
        business::{
            nov_privacy::note_state::private_economy::read_first_reward, quoted_transfer::Account,
            uca_spend_state::read_account_authority_with,
        },
        persistence::{DetachedCandidateArchive, StorageDomain},
        state::tree::{read_state_membership_v1, read_state_value, read_state_value_with_path},
    };
    use novovm_protocol::private_nov::{
        private_note_state_key_v1, private_nov_note_nullifier_v1, private_nullifier_state_key_v1,
    };
    let root: [u8; 32] = serde_json::from_str(&std::env::var("NOVOVM_H2_CERTIFIED_ROOT")?)?;
    ensure!(root != [0; 32], "missing certified H2 root");
    let path =
        std::path::PathBuf::from(std::env::var_os("NOVOVM_H2_DETACHED_STORES").context("stores")?);
    files::check_path(&path)?;
    let Restored {
        owner: custody,
        check,
        account,
        controller,
        view,
    } = reopen_wallet()?;
    let chain = check.chain;
    let genesis = check.genesis;
    let domain = StorageDomain {
        chain_id: chain,
        genesis_config_commitment: genesis,
        protocol_commitment:
            crate::native_pipeline::service::config::phone_recovery_genesis_protocol_commitment(),
    };
    let payer = Account::try_from(account.as_bytes()).map_err(anyhow::Error::msg)?;
    let nk = view.nullifier_key(chain, &genesis, &account)?;
    let note_key = private_note_state_key_v1(chain, &genesis, &check.commitment)?;
    let mut expected = None;
    for index in 0..4 {
        let db =
            DetachedCandidateArchive::open(&path.join(format!("node-{index}.rocksdb")), domain)?;
        let body = db.isolated_reward_at(2, root)?;
        let [raw] = body.raw_transactions() else {
            anyhow::bail!("expected one isolated enrollment");
        };
        let packet = novovm_protocol::native_economics::reward::packet::decode(raw)?;
        ensure!(
            packet.context.parent == body.parent_state_root(),
            "wrong archived parent"
        );
        let issued = read_first_reward(&db, root, chain, genesis, &account, raw)?;
        ensure!(
            read_first_reward(&db, root, chain, genesis, &packet.claims[1].account, raw).is_err(),
            "treasury accepted as applicant"
        );
        // A changed proof leaves the issued notes, claims and signed request
        // intact. Even a well-framed substitution must fail the H2 packet pin.
        let mut altered = raw.clone();
        let proof_end = altered.len() - packet.request.len();
        altered[proof_end - 1] ^= 1;
        novovm_protocol::native_economics::reward::packet::decode(&altered)?;
        ensure!(
            read_first_reward(&db, root, chain, genesis, &account, &altered)
                .is_err_and(|e| e.to_string()
                    == "first reward differs from authenticated receiving credential"),
            "substituted recovery proof did not fail the enrollment binding"
        );
        let mut wrong_pin = raw.clone();
        let offset = raw.len()
            - packet.request.len()
            - 2 * novovm_protocol::native_economics::reward::packet::RECOVERY_PROOF_BYTES
            - 32;
        wrong_pin[offset] ^= 1;
        ensure!(
            read_first_reward(&db, root, chain, genesis, &account, &wrong_pin)
                .is_err_and(|e| e.to_string() == "first enrollment reward source mismatch"),
            "altered economic domain did not fail the source binding"
        );
        ensure!(
            issued.output.note_commitment == check.commitment
                && issued.output.recovery_ciphertext_digest == check.digest
                && issued.recovery_ciphertext == check.ciphertext,
            "different certified reward"
        );
        let leaf = if let Some(recipient) = &packet.recipient {
            ensure!(
                check.certified_recipient == Some(Sha256::digest(raw).into())
                    && check.destination_packet == Some(Sha256::digest(recipient.inner).into())
                    && check.destination_keys
                        == Some([
                            recipient.evidence[64..96].try_into()?,
                            recipient.evidence[128..160].try_into()?
                        ]),
                "reopened wallet differs from certified recipient"
            );
            ensure!(
                read_first_reward(&db, root, chain, genesis, &account, recipient.inner).is_err(),
                "stripped Classic receipt"
            );
            if index == 0 {
                let dir = std::path::PathBuf::from(std::env::var_os(DIR).context("wallet")?);
                open_certified_recipient(&custody, &dir, raw, chain, genesis)?;
                println!("H2 protected Classic opening matched certified one-time key, amount, commitment and view tag");
            }
            crate::native_pipeline::business::nov_privacy::note_state::issued_recovery::recipient_value(&check.digest,recipient)
        } else {
            ensure!(
                check.destination_keys.is_none() && check.certified_recipient.is_none(),
                "missing Classic receipt"
            );
            check.digest.to_vec()
        };
        let note =
            read_state_membership_v1(&db, root, &note_key, &leaf)?.context("missing note")?;
        let nf = private_nov_note_nullifier_v1(chain, &genesis, &issued.output, &nk);
        let spent = private_nullifier_state_key_v1(chain, &genesis, &nf)?;
        ensure!(
            read_state_value(&db, root, &spent)?.is_none(),
            "reward already spent"
        );
        let mut depths = Vec::new();
        let record = read_account_authority_with(chain, &genesis, &payer, |key| {
            let (value, path) = read_state_value_with_path(&db, root, key)?;
            if value.is_some() {
                depths.push(path.len());
            }
            Ok(value)
        })?;
        ensure!(
            record.active
                && record.management_key_ref == controller
                && record.asset == novovm_protocol::uca_spend::NATIVE_NOV_ASSET,
            "wrong H2 controller"
        );
        ensure!(depths.len() == 2, "unexpected controller layout");
        if index == 0 {
            // Reconstruct only the preserved inner request. The outer hash,
            // recipient keys and typed leaf were checked against each root above.
            let raw = packet
                .recipient
                .as_ref()
                .map_or(raw.as_slice(), |r| r.inner);
            use novovm_wallet::{
                enrollment_reward::EnrollmentRewardPacket, ExpectedNovRecipientAuthority,
                SignedNovViewingKey,
            };
            let path = std::path::PathBuf::from(
                std::env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("library")?,
            );
            ensure!(
                format!("{:X}", Sha256::digest(fs::read(&path)?))
                    == std::env::var("NOVOVM_AOEM_TEST_SHA256")?,
                "runtime pin"
            );
            let owner = AoemExecFacade::open(&path, AoemExecOpenOptions::default())?;
            // Keep both qualification DLLs mapped through worker and TLS teardown.
            // This test loads one pinned H0 library per process.
            static PAIR: std::sync::OnceLock<aoem_bindings::genesis_pair::Qualification> =
                std::sync::OnceLock::new();
            let loaded = aoem_bindings::genesis_pair::Qualification::load()?;
            let pair = PAIR.get_or_init(|| loaded);
            let recovery = aoem_bindings::genesis_pair::RecoveryQualification::load()?;
            let vault = Account::try_from(packet.context.treasury.as_bytes())
                .map_err(anyhow::Error::msg)?;
            let treasury = read_account_authority_with(chain, &genesis, &vault, |key| {
                read_state_value(&db, root, key)
            })?;
            let authorities = [(&record, &account), (&treasury, &packet.context.treasury)].map(
                |(r, recipient)| ExpectedNovRecipientAuthority {
                    chain_id: chain,
                    genesis: &genesis,
                    account: recipient,
                    active: r.active,
                    authorization_epoch: r.current_spend_epoch,
                    management_key_ref: r.management_key_ref,
                },
            );
            let signed = novovm_protocol::native_economics::SignedEconomicEnrollmentV1::decode(
                packet.request,
            )?;
            let (_, binding) = signed.check_shape()?;
            crate::native_pipeline::business::uca_registration::paid_enrollment::PaidEnrollment::verify_for_export(
                &owner, packet.request, binding, packet.context.position.height,
            )?;
            let keys = [signed.receiving_public_key.as_slice(), packet.controller];
            if let Some(candidate) = std::env::var_os("NOVOVM_AOEM_REWARD_LIBRARY") {
                // Archive verification requires only public inputs. Fresh proving is opt-in.
                // This check does not reissue funds or certify an activation rule.
                let path = std::fs::canonicalize(candidate)?;
                let digest = format!("{:X}", Sha256::digest(fs::read(&path)?));
                ensure!(
                    digest == std::env::var("NOVOVM_AOEM_REWARD_SHA256")?,
                    "wrong AOEM reward runtime"
                );
                let runtime = AoemExecFacade::open(path, AoemExecOpenOptions::default())?;
                let mut session = novovm_exec::nov_payment_proof::NovRewardSession::new(&runtime)?;
                let public = packet.frame[..647].try_into()?;
                let proof = packet.frame[683..].try_into()?;
                let epoch = packet.claims[1].authorization_epoch;
                session.verify_pair(public, epoch, proof)?;
                ensure!(
                    session
                        .verify_pair(public, epoch.checked_add(1).context("epoch")?, proof)
                        .is_err(),
                    "runtime accepted wrong treasury epoch"
                );
                let instances = packet.recovery_instances(0)?;
                let proofs = packet.recovery_proofs.context("missing recovery proofs")?;
                for (i, input) in instances.iter().enumerate() {
                    session.verify_recovery(input, proofs[i])?;
                    ensure!(
                        session.verify_recovery(input, proofs[1 - i]).is_err(),
                        "runtime accepted wrong recovery slot"
                    );
                }
                // Only use a locally pinned prover for fresh witnesses. The
                // historical request is re-proved offline, never re-issued.
                if std::env::var_os("NOVOVM_H2_REPROVE").is_some() {
                    use crate::native_pipeline::business::uca_registration::paid_enrollment::PaidEnrollment;
                    use novovm_wallet::enrollment_reward::{
                        reopen_windows_enrollment, EnrollmentRewardRequest,
                    };
                    let parent = body.parent_state_root();
                    let verify = |bytes: &[u8], request: &[u8], root| {
                        PaidEnrollment::verify_first_reward_at(
                            &runtime,
                            bytes,
                            request,
                            (chain, genesis),
                            root,
                            |key| read_state_value(&db, root, key),
                        )
                    };
                    verify(raw, packet.request, parent)?;
                    ensure!(verify(raw, &[], parent).is_err(), "wrong review accepted");
                    ensure!(
                        verify(raw, packet.request, root).is_err(),
                        "wrong head accepted"
                    );
                    println!("H1 verified original NUIR08 against certified prefix");
                    let fresh = tempfile::tempdir()?;
                    let sealed = fresh.path().join("fresh.sealed");
                    let make = || EnrollmentRewardRequest {
                        request: packet.request,
                        context: &packet.context,
                        economic_pin: packet.economic_pin,
                        authorities: [&authorities[0], &authorities[1]],
                        recipients: std::array::from_fn(|i| SignedNovViewingKey {
                            claim: &packet.claims[i],
                            controller_public_key: keys[i],
                            signature: packet.signatures[i],
                        }),
                    };
                    let wrong = NovNoteViewingKeyV1::generate()?;
                    ensure!(
                        make()
                            .prove_and_store_windows(&runtime, &wrong, &sealed)
                            .is_err()
                            && !sealed.try_exists()?,
                        "wrong viewing key published a packet"
                    );
                    let start = std::time::Instant::now();
                    let bytes = make().prove_and_store_windows(&runtime, &view, &sealed)?;
                    let prove_ms = start.elapsed().as_millis();
                    ensure!(bytes != *raw, "returned archived packet");
                    let reopened = reopen_windows_enrollment(&sealed, packet.request, &view)?;
                    ensure!(*reopened == bytes, "fresh sealed packet changed");
                    let start = std::time::Instant::now();
                    verify(&reopened, packet.request, parent)?;
                    let verify_ms = start.elapsed().as_millis();
                    println!("Fresh NUIR08 bytes={} prove_store_ms={prove_ms} independent_verify_ms={verify_ms}", bytes.len());
                }
                println!("AOEM reward wire {digest} verified H2 pair and both recoveries, rejected wrong epoch and swapped slots");
            }
            let mut parts = EnrollmentRewardPacket {
                request: packet.request,
                recipients: std::array::from_fn(|i| SignedNovViewingKey {
                    claim: &packet.claims[i],
                    controller_public_key: keys[i],
                    signature: packet.signatures[i],
                }),
                frame: packet.frame,
                recovery_proofs: packet.recovery_proofs.context("missing proofs")?,
            };
            use novovm_wallet::enrollment_reward::reopen_windows_enrollment;
            let scratch = tempfile::tempdir()?;
            let path = scratch.path().join("enrollment.sealed");
            // Simulate an interrupted, unpublished write in the same private directory.
            let orphan = scratch.path().join(".enrollment-interrupted");
            files::create(&orphan, &protect(&raw[..32])?)?;
            let partial = fs::read(&orphan)?;
            let store = |key: &NovNoteViewingKeyV1| {
                parts.assemble_and_store_windows(
                    &owner,
                    &packet.context,
                    packet.economic_pin,
                    [&authorities[0], &authorities[1]],
                    |s, epoch, proof| pair.verify_reward(s, epoch, proof),
                    |instance, proof| recovery.verify(instance, proof),
                    key,
                    &path,
                )
            };
            let other = NovNoteViewingKeyV1::generate()?;
            ensure!(
                store(&other).is_err() && !path.try_exists()?,
                "wrong key saved"
            );
            ensure!(store(&view)? == *raw, "wrong stored packet");
            ensure!(
                fs::read(&orphan)? == partial,
                "retry touched a foreign stage"
            );
            let sealed = fs::read(&path)?;
            ensure!(
                sealed != *raw && store(&view)? == *raw && fs::read(&path)? == sealed,
                "non-idempotent storage"
            );
            let reopened = reopen_windows_enrollment(&path, packet.request, &view)?;
            ensure!(*reopened == *raw, "wrong reopened packet");
            read_first_reward(&db, root, chain, genesis, &account, &reopened)?;
            ensure!(
                reopen_windows_enrollment(&path, packet.request, &other).is_err(),
                "wrong key reopened"
            );
            ensure!(
                reopen_windows_enrollment(&path, &packet.request[1..], &view).is_err(),
                "wrong request reopened"
            );
            let mut bad = sealed;
            bad[0] ^= 1;
            fs::write(&path, &bad)?;
            ensure!(
                reopen_windows_enrollment(&path, packet.request, &view).is_err()
                    && store(&view).is_err()
                    && fs::read(&path)? == bad,
                "damaged record silently replaced"
            );
            println!("Windows SDK protected NUIR08 readback and authenticated issuance matched; rejected wrong key, request and corruption");
            let assemble = |input: &EnrollmentRewardPacket<'_>, pin| {
                input.assemble(
                    &owner,
                    &packet.context,
                    pin,
                    [&authorities[0], &authorities[1]],
                    |s, epoch, proof| pair.verify_reward(s, epoch, proof),
                    |instance, proof| recovery.verify(instance, proof),
                )
            };
            ensure!(
                assemble(&parts, packet.economic_pin)? == *raw,
                "SDK changed finalized packet"
            );
            ensure!(assemble(&parts, [0; 32]).is_err(), "empty domain accepted");
            parts.recovery_proofs.swap(0, 1);
            ensure!(
                assemble(&parts, packet.economic_pin).is_err(),
                "swapped recovery proofs accepted"
            );
            parts.recovery_proofs.swap(0, 1);
            let mut corrupted = packet.frame.to_vec();
            *corrupted.last_mut().context("empty frame")? ^= 1;
            parts.frame = &corrupted;
            ensure!(
                assemble(&parts, packet.economic_pin).is_err(),
                "corrupted reward proof accepted"
            );
            println!("SDK reconstructed exact NUIR08 and rejected empty pin, swapped proofs and corrupted reward proof");
        }
        let observed = (note.len(), depths, record.current_spend_epoch);
        if let Some(prior) = expected.as_ref() {
            ensure!(prior == &observed, "stores disagree");
        }
        println!("H2 store={index} note_depth={} controller_depths={:?} epoch={} legacy_nullifier_absent=true reward_source_checked=true",observed.0,observed.1,observed.2);
        expected = Some(observed);
    }
    Ok(())
}

/// Each invocation reopens the signed profile, certified cache and DPAPI packet
/// in a separate host process. No signing, submission or state import by the CLI.
pub(super) fn check_installed_reward(
    ctl: &std::ffi::OsStr,
    state: &Path,
    wallet: &Path,
    request: &[u8],
    raw: &[u8],
    parent: [u8; 32],
) -> Result<()> {
    let profile = state.join("profile.json");
    let pin = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    let profile_pin = pin(&fs::read(&profile)?);
    let request_pin = pin(request);
    let packet_pin = pin(raw);
    let reviewed = state.join("reviewed-first-reward.nuir");
    files::create(&reviewed, request)?;
    let run = |review: &str, packet: &str| {
        std::process::Command::new(ctl)
            .args(["native-genesis", "verify-first-reward", "--profile"])
            .arg(&profile)
            .arg("--profile-sha256")
            .arg(&profile_pin)
            .arg("--state-dir")
            .arg(state.join("producer"))
            .arg("--reviewed-request")
            .arg(&reviewed)
            .arg("--request-sha256")
            .arg(review)
            .arg("--sealed-reward")
            .arg(wallet.join("enrollment.sealed"))
            .arg("--packet-sha256")
            .arg(packet)
            .output()
    };
    for attempt in 1..=2 {
        let started = std::time::Instant::now();
        let out = run(&request_pin, &packet_pin)?;
        let elapsed = started.elapsed().as_micros();
        ensure!(
            out.status.success(),
            "installed reward host rejected H1: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        let data = &report["data"];
        ensure!(
            report["ok"] == true
                && report["command"] == "native-genesis"
                && data["action"] == "verify-first-reward"
                && data["packet_sha256"] == packet_pin
                && data["request_sha256"] == request_pin
                && data["parent_state_root"] == rpc::hex(&parent)
                && data["submitted"] == false
                && data["issued"] == false,
            "installed host did not confirm the reviewed packet and parent"
        );
        println!("H2 installed CLI attempt={attempt} open_verify_us={elapsed} packet_sha256={packet_pin}");
    }
    ensure!(
        !run(&request_pin, &"00".repeat(32))?.status.success()
            && !run(&"00".repeat(32), &packet_pin)?.status.success(),
        "installed host accepted substituted digests"
    );
    println!("Installed H1 host verified protected NUIR08 twice across process exit and rejected both substituted digests");
    Ok(())
}

/// Only in a fresh Windows qualification wallet, never an archived reward.
/// The detached consent stays local. Do not append it to registration traffic.
pub(super) fn check_first_destination(
    request: novovm_wallet::enrollment_reward::EnrollmentRewardRequest<'_>,
    owner: &AoemExecFacade,
    crypto: &MldsaRuntime,
    view: &NovNoteViewingKeyV1,
    dir: &Path,
    state: &Path,
) -> Result<Vec<u8>> {
    use rand::RngCore;
    let profile = state.join("profile.json");
    let verifier = InstalledUcaAuthority::open_with_state_dir(
        &profile,
        &format!("{:x}", Sha256::digest(fs::read(&profile)?)),
        &state.join("producer"),
    )?;
    #[cfg(feature = "isolated-classic-reward")]
    let output_index = verifier.applicant_output_index(request.context)?;
    let chain = request.context.chain;
    let reviewed = request.request;
    let create = |name: &str| -> Result<Zeroizing<[u8; 32]>> {
        let mut secret = Zeroizing::new([0; 32]);
        loop {
            rand::rngs::OsRng
                .try_fill_bytes(secret.as_mut())
                .map_err(|_| anyhow::anyhow!("entropy unavailable"))?;
            if secret[31] < 16 && *secret != [0; 32] {
                break;
            }
        }
        files::create(&dir.join(name), &protect(secret.as_ref())?)?;
        Ok(secret)
    };
    let destination = owner.classic_destination(
        &create("classic-spend.sealed")?,
        &create("classic-view.sealed")?,
    )?;
    let spend = reopen_classic_key(dir, "classic-spend.sealed")?;
    let viewing = reopen_classic_key(dir, "classic-view.sealed")?;
    let (raw, mut approval) = request.prove_and_approve_first_destination_windows(
        owner,
        view,
        &destination,
        (&spend, &viewing),
        &dir.join("enrollment.sealed"),
        |expected, message, context| {
            let role = PurposeV1::AssetManagement;
            let key = load_mldsa(
                &dir.join(format!("{role:?}.sealed")),
                role,
                chain,
                |pk, sk, challenge| {
                    ensure!(pk == expected, "wrong applicant");
                    crypto.sign(pk, sk, challenge, role.pair_context())?;
                    Ok(())
                },
            )?;
            ensure!(key.public_key == expected, "wrong receiving key");
            Ok(crypto.sign(expected, &key.expanded_secret_key, message, context)?)
        },
    )?;
    let check = |a: &novovm_exec::nov_payment_proof::DestinationApproval| {
        verifier.verify_first_reward_destination(reviewed, &raw, a)
    };
    check(&approval)?;
    let other = create("classic-negative.sealed")?;
    approval.destination = owner.classic_destination(&other, &viewing)?;
    ensure!(check(&approval).is_err(), "accepted substituted spend key");
    approval.destination = owner.classic_destination(&spend, &other)?;
    ensure!(check(&approval).is_err(), "accepted substituted view key");
    approval.destination = destination;
    approval.signature[0] ^= 1;
    ensure!(check(&approval).is_err(), "accepted changed signature");
    approval.signature[0] ^= 1;
    check(&approval)?;
    if std::env::var_os("NOVOVM_H2_CHECK_CLASSIC_RECIPIENT").is_some() {
        let start = std::time::Instant::now();
        let mut evidence = novovm_exec::nov_payment_proof::NovRewardSession::prove_first_recipient(
            owner, &raw, &approval,
        )?;
        let prove_us = start.elapsed().as_micros();
        let start = std::time::Instant::now();
        verifier.verify_first_reward_recipient(reviewed, &raw, &approval, &evidence)?;
        let verify_us = start.elapsed().as_micros();
        // Substitute a different commitment without changing the authorization.
        evidence[256] ^= 1;
        ensure!(
            verifier
                .verify_first_reward_recipient(reviewed, &raw, &approval, &evidence)
                .is_err(),
            "accepted substituted Classic commitment"
        );
        evidence[256] ^= 1;
        *evidence.last_mut().context("missing recipient proof")? ^= 1;
        ensure!(
            verifier
                .verify_first_reward_recipient(reviewed, &raw, &approval, &evidence)
                .is_err(),
            "accepted altered Classic recipient proof"
        );
        *evidence.last_mut().context("missing recipient proof")? ^= 1;
        println!("Classic recipient verified; commitment and proof substitutions rejected; prove_selfcheck_us={prove_us} independent_with_envelope_us={verify_us} evidence_bytes={}", evidence.len());
        #[cfg(feature = "isolated-classic-reward")]
        return Ok(
            novovm_protocol::native_economics::reward::packet::attach_recipient_at(
                &raw,
                &approval.signature,
                &evidence,
                output_index,
            )?,
        );
    }
    ensure!(
        !cfg!(feature = "isolated-classic-reward"),
        "missing isolated recipient evidence"
    );
    Ok(raw)
}

/// Resume the pinned qualification domain. No CreateNew fallback, key
/// generation for existing roles, bootstrap promotion or trust from a marker.
#[cfg(feature = "isolated-classic-reward")]
pub(in super::super::super::super) fn resume_classic(
    runtime: &AoemExecFacade,
    library: &Path,
) -> Result<()> {
    use crate::native_pipeline::{
        business::nov_privacy::note_state::private_economy,
        consensus::{statement::finalized_header, wire},
        persistence::{DetachedCandidateArchive, StorageDomain},
        state::tree::read_state_value,
    };
    use novovm_exec::resident::classic_privacy::RING_SIZE;
    use std::path::PathBuf;
    ensure!(
        std::env::var_os("NOVOVM_H2_CHECK_CLASSIC_RECIPIENT").is_some()
            && std::env::var_os("NOVOVM_H2_CHECK_CLASSIC_DESTINATION").is_some(),
        "Classic custody required"
    );
    // Existing skips the initial prover, which normally retains the H0
    // module. Both verifier modules can own worker threads and TLS callbacks
    // beyond an individual call. Keep code (not wallet data) until exit.
    use aoem_bindings::genesis_pair::{Qualification, RecoveryQualification};
    static PAIR: std::sync::OnceLock<Qualification> = std::sync::OnceLock::new();
    RecoveryQualification::load()?; // Already retained by the binding.
    PAIR.set(Qualification::load()?)
        .map_err(|_| anyhow::anyhow!("isolated resume already started in this process"))?;
    eprintln!("Classic resume: pinned proof modules loaded");
    let wallet = PathBuf::from(std::env::var_os(DIR).context("existing wallet")?);
    let operator = wallet.with_extension("operator");
    let context = unprotect(&files::read_bounded(
        &operator.join("initialization.sealed"),
        MAX_PROTECTED_BYTES,
    )?)?;
    ensure!(
        format!("{:x}", Sha256::digest(&context)) == std::env::var("NOVOVM_H2_OPERATOR_SHA256")?,
        "operator initialization pin mismatch"
    );
    type Paths = (PathBuf, PathBuf, PathBuf, Option<PathBuf>);
    let (genesis, init, anchor, pin, paths): (
        config::GenesisConfig,
        UcaInitializationConfigV2,
        ParentPoint,
        [u8; 32],
        [Paths; 4],
    ) = serde_json::from_slice(&context)?;
    let chain = genesis.chain_id;
    let domain = genesis.genesis_config_commitment;
    let pending = std::env::var("NOVOVM_TEST_CONSECUTIVE_REWARDS")? == "resume-h1";
    ensure!(
        format!("{:X}", Sha256::digest(fs::read(library)?))
            == std::env::var("NOVOVM_AOEM_TEST_SHA256")?,
        "runtime pin"
    );
    let root: [u8; 32] = if pending {
        anchor.state_root
    } else {
        serde_json::from_str(&std::env::var("NOVOVM_H2_CERTIFIED_ROOT")?)?
    };
    ensure!(
        anchor.height == 1
            && genesis.validators.len() == 4
            && genesis.protocol_commitment == config::phone_recovery_genesis_protocol_commitment()
            && init.expected_signing_domain == domain
            && root != [0; 32],
        "invalid isolated domain"
    );
    let grant = &init
        .qualification_pair
        .as_ref()
        .context("missing private genesis")?
        .treasury_view;
    let view = load_view(&operator)?;
    ensure!(
        view.public_key() == grant.viewing_public,
        "treasury custody mismatch"
    );
    let dir =
        PathBuf::from(std::env::var_os("NOVOVM_H2_DETACHED_STORES").context("original stores")?);
    files::check_path(&dir)?;
    if !pending {
        // Only the independently pinned original configuration is relevant.
        // Selecting another test entry must not override its signed policy.
        ensure!(
            genesis.policy
                == crate::native_pipeline::service::uca_native_tests::uca_v2_payment_policy()?,
            "retained domain does not match UCA V2 payment policy"
        );
    }
    let restored = if pending {
        for file in [
            "reward.sealed",
            "expected.sha256.sealed",
            "recipient.sealed",
        ] {
            ensure!(
                !wallet.join(file).try_exists()?,
                "existing H2 material; refusing reconstruction"
            );
        }
        None
    } else {
        let record = reopen_wallet()?;
        ensure!(
            (record.check.chain, record.check.genesis) == (chain, domain),
            "wallet domain mismatch"
        );
        Some(record)
    };
    let storage = StorageDomain {
        chain_id: chain,
        genesis_config_commitment: domain,
        protocol_commitment: genesis.protocol_commitment,
    };
    let mut first = None;
    let (reserved, mut configs) = loopback_configs(
        &dir,
        library,
        &genesis,
        &init,
        FixtureFlow::RewardFinality,
        |i| (&paths[i].1, &paths[i].2, &genesis.validators[i].public_key),
    )?;
    for (i, c) in configs.iter_mut().enumerate() {
        ensure!(c.database == paths[i].0, "unexpected validator store");
        let path = paths[i]
            .3
            .as_ref()
            .context("missing original network path")?;
        ensure!(c.database.exists(), "missing original validator database");
        if pending && i == 2 {
            ensure!(
                !path.with_extension("enrolled.json").try_exists()?,
                "device already enrolled"
            );
        }
        c.novonet_config_file = Some(if i == 2 && !pending {
            path.with_extension("enrolled.json")
        } else {
            path.clone()
        });
        let Some(restored) = restored.as_ref() else {
            continue;
        };
        let db = DetachedCandidateArchive::open(&c.database, storage)?;
        let body = db.isolated_reward_at(2, root)?;
        let [raw] = body.raw_transactions() else {
            anyhow::bail!("expected one H2 issuance")
        };
        ensure!(
            body.parent_state_root() == anchor.state_root
                && restored.check.certified_recipient == Some(Sha256::digest(raw).into()),
            "H2 origin changed"
        );
        private_economy::read_first_reward(&db, root, chain, domain, &restored.account, raw)?;
        if i == 0 {
            open_certified_recipient(runtime, &wallet, raw, chain, domain)?;
            first = Some(raw.clone());
        }
    }
    let _credential = config::test_custody::TestCredentialGuard::new(&dir)?;
    let transport = novovm_relay::purpose_keys::read_mldsa_material(
        &dir.join("test-transport-application-client.sealed"),
        PurposeV1::Transport,
        chain,
    )?;
    let client = AoemConsensusCrypto::new(runtime)?.transport_identity(transport)?;
    drop(reserved);
    let (mut nodes, mut clients) = reopen(&configs, &client)?;
    let result = (|| -> Result<()> {
        let Some(restored) = restored else {
            ensure!(
                nodes.iter().all(|n| n.node.controller.parent() == anchor)
                    && nodes[2].node.bootstrap_limited(),
                "not at original H1"
            );
            ensure!(heads(&mut nodes,&mut clients,1,0)?.iter().all(|h| h.state_root==anchor.state_root && h.block_hash==anchor.block_hash),"published H1 mismatch");
            let state = authority_proof::read_certified_state(
                &mut nodes,
                anchor.state_root,
                Instant::now() + TIMEOUT,
            )?;
            let (count, _, _, contribution) = private_economy::verified_supply(pin, |k| {
                read_state_value(&state, anchor.state_root, k)
            })?;
            ensure!(
                count == 0 && contribution == 0,
                "nonempty enrollment prefix"
            );
            eprintln!("Classic resume: four H1 heads and empty supply prefix checked");
            let h0 = archived_parent(&mut nodes)?;
            let header = header_at(&mut nodes, &mut clients[0], 1)?;
            let mut snapshot = offline_authorities(
                &configs[0],
                nodes[0].node.validators.hash(),
                h0,
                1,
                &header,
                &state,
            )?
            .0;
            let crypto = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
            eprintln!("Classic resume: H1 authorities reopened");
            return run_paid_enrollment(
                0,
                true,
                &mut first,
                runtime,
                &crypto,
                &mut configs,
                &client,
                &mut nodes,
                &mut clients,
                &mut snapshot,
                pin,
                grant,
                &view,
                FixtureFlow::RewardFinality,
                None,
            );
        };
        let required = u64::try_from(RING_SIZE)?;
        let mut parent = anchor;
        let mut origins = std::collections::BTreeMap::new();
        let mut keys = std::collections::BTreeSet::new();
        loop {
            let tip = nodes[0].node.controller.parent();
            ensure!(tip.height > parent.height, "no certified issuance progress");
            ensure!(
                tip.height >= 2
                    && tip.height <= required + 1
                    && nodes.iter().all(|n| n.node.controller.parent() == tip)
                    && !nodes[2].node.bootstrap_limited(),
                "inconsistent enrollment tip or missing operator"
            );
            let published = heads(&mut nodes, &mut clients, tip.height, 0)?;
            ensure!(
                published
                    .iter()
                    .all(|h| h.state_root == tip.state_root && h.block_hash == tip.block_hash),
                "published tip mismatch"
            );
            let mut snapshot = None;
            let state = authority_proof::read_certified_state(
                &mut nodes,
                tip.state_root,
                Instant::now() + TIMEOUT,
            )?;
            for height in parent.height + 1..=tip.height {
                let mut archive = ArchiveRead::new(
                    height,
                    tip,
                    nodes[0].node.controller.context(),
                    nodes[0].node.validators.clone(),
                )?;
                let deadline = Instant::now() + TIMEOUT;
                let block = loop {
                    ensure!(
                        Instant::now() < deadline,
                        "certified issuance archive timeout"
                    );
                    if let Some(result) = archive.poll(&nodes[0].node.pipeline)? {
                        break result.context("missing certified issuance")?;
                    }
                    tick(&mut nodes)?;
                };
                ensure!(block.parent() == parent, "unrelated issuance archive");
                let header = finalized_header::encode(&block)?;
                let ctx = wire::Context {
                    height,
                    parent_block_hash: parent.block_hash,
                    parent_decision_hash: parent.decision_hash,
                    ..nodes[0].node.controller.context()
                };
                let verified =
                    finalized_header::verify(&header, &nodes[0].node.validators, ctx, &parent)?;
                let origin = private_economy::certified_classic_origin(
                    &state,
                    tip.state_root,
                    &verified,
                    block.stored(),
                )?;
                ensure!(
                    keys.insert(origin.public_key)
                        && origins.insert(origin.output_index, origin).is_none(),
                    "repeated certified destination or slot"
                );
                if height == 2 {
                    ensure!(
                        verified.point().state_root == root
                            && Some(origin.transaction_hash) == restored.check.certified_recipient,
                        "H2 not in certified history"
                    );
                }
                if height == tip.height {
                    ensure!(verified.point() == tip, "unverified tip");
                    if height <= required {
                        snapshot = Some(
                            offline_authorities(
                                &configs[0],
                                nodes[0].node.validators.hash(),
                                parent,
                                height,
                                &header,
                                &state,
                            )?
                            .0,
                        );
                    }
                }
                parent = verified.point();
            }
            let (count, _, _, contribution) = private_economy::verified_supply(pin, |k| {
                read_state_value(&state, tip.state_root, k)
            })?;
            ensure!(
                count.checked_add(1) == Some(tip.height)
                    && contribution == 0
                    && u64::try_from(origins.len())? == count,
                "invalid certified reward prefix"
            );
            println!(
                "Certified isolated enrollment prefix re-opened: {} distinct Classic origins",
                origins.len()
            );
            if count == required {
                return Ok(());
            }
            let mut snapshot = snapshot.context("missing certified enrollment snapshot")?;
            let crypto = runtime.mldsa_runtime_v1(AoemMldsaParameterSet::MlDsa65)?;
            for prior in count..required {
                run_paid_enrollment(
                    prior,
                    true,
                    &mut first,
                    runtime,
                    &crypto,
                    &mut configs,
                    &client,
                    &mut nodes,
                    &mut clients,
                    &mut snapshot,
                    pin,
                    grant,
                    &view,
                    FixtureFlow::RewardFinality,
                    None,
                )?;
            }
        }
    })();
    let closed = shutdown(nodes);
    result.and(closed)
}

#[cfg(feature = "isolated-classic-reward")]
use crate::native_pipeline::business::nov_privacy::note_state::issued_recovery::IssueOutput;

// Only for the first pre-publication rejection. Never issue another request,
// replace a controller or trust the sealed record as evidence of finality.
#[cfg(feature = "isolated-classic-reward")]
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn resume_approved(
    owner: &AoemExecFacade,
    crypto: &MldsaRuntime,
    dir: &Path,
    state: &Path,
    node: &ResidentConfig,
    chain: u64,
    parent: [u8; 32],
    pin: [u8; 32],
) -> Result<(
    MldsaKeyPair,
    MldsaKeyPair,
    MldsaKeyPair,
    novovm_protocol::native_economics::SignedEconomicEnrollmentV1,
    NovNoteViewingKeyV1,
    Vec<u8>,
    IssueOutput,
    IssueOutput,
)> {
    use novovm_exec::nov_payment_proof::{DestinationApproval, NovRewardSession};
    use novovm_protocol::native_economics::{reward::packet, SignedEconomicEnrollmentV1};
    let read = |name: &str| unprotect(&files::read_bounded(&dir.join(name), MAX_PROTECTED_BYTES)?);
    let inner = read("enrollment.sealed")?;
    ensure!(
        format!("{:x}", Sha256::digest(&inner)) == std::env::var("NOVOVM_H2_INNER_SHA256")?,
        "original CLI packet pin mismatch"
    );
    let p = packet::decode(&inner)?;
    ensure!(
        p.recipient.is_none()
            && p.recovery_proofs.is_some()
            && p.economic_pin == pin
            && p.context.chain == chain
            && p.context.parent == parent
            && p.context.prior_count == 0
            && p.context.position.height == 2
            && p.context.position.index == 0,
        "not the unsubmitted original H2 request"
    );
    let signed = SignedEconomicEnrollmentV1::decode(p.request)?;
    let (first, _) = signed.check_shape()?;
    let view = load_view(dir)?;
    novovm_wallet::enrollment_reward::check_recovered_enrollment(&inner, &signed.encode()?, &view)?;
    let load = |purpose: PurposeV1, expected: &[u8]| -> Result<MldsaKeyPair> {
        let key = load_mldsa(
            &dir.join(format!("{purpose:?}.sealed")),
            purpose,
            chain,
            |pk, sk, msg| {
                ensure!(pk == expected, "unexpected original applicant role");
                crypto.sign(pk, sk, msg, purpose.pair_context())?;
                Ok(())
            },
        )?;
        ensure!(key.public_key == expected, "applicant key mismatch");
        Ok(MldsaKeyPair {
            public_key: key.public_key,
            expanded_secret_key: key.expanded_secret_key,
        })
    };
    let root = load(PurposeV1::Identity, &first.root_public_key)?;
    let device = load(PurposeV1::Transport, &first.device_public_key)?;
    ensure!(
        read_enrollment_device(node, chain)?.public_key == device.public_key,
        "wrong bootstrap device"
    );
    let wallet = load(PurposeV1::AssetManagement, &signed.receiving_public_key)?;
    let approval = DestinationApproval {
        destination: owner.classic_destination(
            &reopen_classic_key(dir, "classic-spend.sealed")?,
            &reopen_classic_key(dir, "classic-view.sealed")?,
        )?,
        signature: read("enrollment.destination.sealed")?.to_vec(),
    };
    let profile = state.join("profile.json");
    let verifier = InstalledUcaAuthority::open_with_state_dir(
        &profile,
        &format!("{:x}", Sha256::digest(fs::read(&profile)?)),
        &state.join("producer"),
    )?;
    eprintln!("Classic resume: original request and protected roles matched");
    verifier.verify_first_reward_destination(p.request, &inner, &approval)?;
    let index = verifier.applicant_output_index(&p.context)?;
    ensure!(index == 0, "first output cursor occupied");
    eprintln!("Classic resume: consent and issuance cursor verified");
    let evidence = NovRewardSession::prove_first_recipient(owner, &inner, &approval)?;
    eprintln!("Classic resume: outer proof produced");
    verifier.verify_first_reward_recipient(p.request, &inner, &approval, &evidence)?;
    let raw = packet::attach_recipient_at(&inner, &approval.signature, &evidence, index)?;
    files::create(&dir.join("recipient.sealed"), &protect(&raw)?)?;
    println!(
        "H2 retained original approval and verified new outer packet_sha256={:x}",
        Sha256::digest(&raw)
    );
    let [reward, fee] = std::array::from_fn(|i| IssueOutput {
        output: p.outputs[i],
        recovery_ciphertext: p.ciphertexts[i].to_vec(),
    });
    Ok((root, device, wallet, signed, view, raw, reward, fee))
}
