//! Candidate selection against an independently authenticated, complete roster.
//! No voter-set mutation. The state owner must verify hardware eligibility,
//! payment, service and address leases before committing the ordered snapshot.
//! Never use an RPC-provided roster, a local observation or a proposal as entropy.
use crate::AoemExecFacade;
use anyhow::{ensure, Result};
use aoem_bindings::grouped_sample::GroupedSample;
use novovm_protocol::{
    nov_network::{CHAIN_ID, GENESIS, PROTOCOL},
    uca_application::{
        application_grant_allows_height, ApplicationGrantReceiptV1, ApplicationGrantSelectorV1,
    },
};

pub mod service;
use service::ArchiveHour;
type Id = [u8; 32];

/// The finalized state pins the epoch, draw size and eligibility policy before
/// any entropy is available. One window can serve many transactions.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DrawWindow {
    pub height: u64,
    pub block: Id,
    pub root: Id,
    pub policy: Id,
    pub epoch: u64,
    pub seats: usize,
}

/// Facts resolved from a closed, independently authenticated assignment.
/// Neither the expected digest nor the observed responder can come from the
/// candidate's registration request. A hash match alone cannot prove uptime.
pub struct ServiceCheck<'a> {
    pub assignment: Id,
    /// Issued after work was assigned. Consume once under that assignment.
    pub challenge: Id,
    /// Key reference assigned by the verified service plan.
    pub witness: Id,
    pub archive: Option<ArchiveHour>,
    pub assigned_device: Id,
    pub expected_result: Id,
    pub observed_device: &'a [u8],
    pub observed_result: &'a [u8],
    pub measured_height: u64,
    pub valid_until: u64,
}

/// A join over the current authorized device, the hardware and lease records
/// and a completed task. All reads must be under the same authenticated root.
pub struct DeviceFacts<'a> {
    pub selector: &'a ApplicationGrantSelectorV1,
    pub grant: &'a ApplicationGrantReceiptV1,
    pub revision: u64,
    pub platform_nullifier: Id,
    pub voting_key: Id,
    pub endpoint: std::net::SocketAddr,
}

pub struct EligibilityRow {
    window: DrawWindow,
    device: Id,
    fields: [u8; 128],
    evidence: Id,
    archive: Option<ArchiveHour>,
}

impl EligibilityRow {
    pub fn order_key(&self) -> &[u8] {
        &self.fields[..64]
    }
}

pub struct DrawIndex<'a> {
    index: GroupedSample<'a>,
    seats: usize,
}

impl AoemExecFacade {
    /// Validate the existing NOVONET grant read under this root. The device
    /// transport key and the vote key retain their separate purposes. This
    /// check alone never confers eligibility.
    pub fn check_draw_device_grant(
        &self,
        window: &DrawWindow,
        selector: &ApplicationGrantSelectorV1,
        current: &ApplicationGrantReceiptV1,
        device: &[u8],
        original_revision: u64,
    ) -> Result<()> {
        current.validate()?;
        ensure!(
            selector.chain_id == CHAIN_ID
                && selector.genesis == GENESIS
                && selector.is_novonet_self_device()
                && device.len() == novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES
                && self.sha256_v1(device)? == selector.device
                && self.sha256_v1(&selector.grant_id_bytes()?)? == current.grant_id
                && current.revision == original_revision
                && !current.revoked
                && current.not_before_height <= window.height
                && application_grant_allows_height(current.expires_at_height, window.height),
            "inactive or mismatched NOVONET device grant"
        );
        Ok(())
    }

    /// No host hashing and no conversion of an unauthenticated service claim
    /// into a voting right. Port changes do not change a device's exit group.
    fn check_service_facts(
        &self,
        window: DrawWindow,
        facts: &DeviceFacts<'_>,
        work: &ServiceCheck<'_>,
    ) -> Result<[u8; 128]> {
        self.check_draw_device_grant(
            &window,
            facts.selector,
            facts.grant,
            work.observed_device,
            facts.revision,
        )?;
        ensure!(
            work.assignment != [0; 32]
                && work.assigned_device == facts.selector.device
                && work.measured_height > 0
                && work.measured_height >= facts.grant.not_before_height
                && work.measured_height <= window.height
                && window.height < work.valid_until
                && !work.observed_result.is_empty()
                && self.sha256_v1(work.observed_result)? == work.expected_result,
            "invalid or stale service result"
        );
        ensure!(
            facts.voting_key != facts.selector.device
                && facts.voting_key != [0; 32]
                && facts.platform_nullifier != [0; 32]
                && novovm_protocol::nov_network::is_public_observed_endpoint_v2(facts.endpoint),
            "invalid role, hardware tag or exit"
        );
        let mut group = b"NOVONET/exit/v1\0".to_vec();
        group.extend_from_slice(&GENESIS);
        group.extend_from_slice(&window.root);
        match facts.endpoint.ip() {
            std::net::IpAddr::V4(v) => group.extend_from_slice(&v.octets()),
            std::net::IpAddr::V6(v) => group.extend_from_slice(&v.octets()),
        }
        let mut fields = [0; 128];
        fields[..32].copy_from_slice(&self.sha256_v1(&group)?);
        fields[32..64].copy_from_slice(&facts.platform_nullifier);
        fields[64..96].copy_from_slice(&facts.voting_key);
        fields[96..].copy_from_slice(&work.assignment);
        Ok(fields)
    }

    /// Canonical rows ordered by (exit, physical nullifier). An entry repeated
    /// under another exit, key or address cannot increase the sample size.
    pub fn prepare_draw<'a>(
        &'a self,
        window: &DrawWindow,
        rows: &[EligibilityRow],
    ) -> Result<DrawIndex<'a>> {
        ensure!(
            window.root != [0; 32]
                && window.block != [0; 32]
                && window.policy != [0; 32]
                && window.height != 0
                && (1..=rows.len()).contains(&window.seats),
            "invalid draw window"
        );
        let mut bytes = b"NOVONET/validator-roster/v2\0".to_vec();
        bytes.extend_from_slice(&CHAIN_ID.to_be_bytes());
        for field in [
            &GENESIS,
            &PROTOCOL,
            &window.block,
            &window.root,
            &window.policy,
        ] {
            bytes.extend_from_slice(field);
        }
        for number in [window.height, window.epoch, window.seats as u64] {
            bytes.extend_from_slice(&number.to_be_bytes());
        }
        // Bind the exact verified device and service statement in canonical
        // row order. Randomized signature bytes must not affect the draw.
        bytes.try_reserve_exact(
            rows.len()
                .checked_mul(32)
                .ok_or_else(|| anyhow::anyhow!("roster overflow"))?,
        )?;
        let mut encoded = Vec::new();
        encoded.try_reserve_exact(rows.len())?;
        // One authorized NOVONET transport cannot represent several platforms.
        let mut devices = std::collections::HashSet::new();
        devices.try_reserve(rows.len())?;
        for row in rows {
            ensure!(row.window == *window, "mixed eligibility windows");
            ensure!(
                devices.insert(row.device.as_slice()),
                "duplicate NOVONET device"
            );
            bytes.extend_from_slice(&row.evidence);
            encoded.push(row.fields);
        }
        ensure!(
            rows.iter()
                .all(|row| !devices.contains(&row.fields[64..96])),
            "a NOVONET transport key cannot also be a voting key"
        );
        drop(devices);
        let context = self.sha256_v1(&bytes)?;
        drop(bytes);
        let index = self.dynlib.grouped_sample(&context, &encoded)?;
        ensure!(
            window.seats <= index.groups(),
            "insufficient independent exits"
        );
        Ok(DrawIndex {
            index,
            seats: window.seats,
        })
    }
}

impl DrawIndex<'_> {
    pub fn commitment(&self) -> Id {
        self.index.commitment()
    }

    /// Recompute the ordered indices only. The consensus owner must first
    /// authenticate the frozen commitment and its unique later beacon output.
    pub fn replay(&self, frozen: Id, beacon: Id) -> Result<Vec<u64>> {
        ensure!(self.commitment() == frozen, "roster changed");
        self.index.sample(&beacon, self.seats)
    }
}

#[test]
#[ignore = "requires an explicitly pinned AOEM grouped-sampling DLL"]
fn grouped_sample_on_pinned_runtime() -> Result<()> {
    use novovm_protocol::native_query::UcaIdentityIdV1;
    use sha2::{Digest, Sha256};
    let dll = std::env::var("AOEM_DRAW_TEST_LIBRARY")?;
    let hash = format!("{:x}", Sha256::digest(std::fs::read(&dll)?));
    ensure!(
        hash == std::env::var("AOEM_DRAW_TEST_SHA256")?,
        "library digest"
    );
    let runtime = AoemExecFacade::open(&dll, Default::default())?;
    use novovm_protocol::native_economics::contribution::{
        content::{ContributionPolicy, Service},
        Day,
    };
    use service::{ServiceSignatures, RECEIPT_CONTEXT, RESPONSE_CONTEXT};
    let signer = runtime.mldsa_runtime_v1(crate::pq_signature::AoemMldsaParameterSet::MlDsa65)?;
    let verify = runtime.service_verifier()?;
    let witness = signer.generate_keypair()?;
    let devices = [
        signer.generate_keypair()?,
        signer.generate_keypair()?,
        signer.generate_keypair()?,
    ];
    let policy = ContributionPolicy {
        rules: [9; 32],
        compute: None,
        storage: Some(2),
        delivery: None,
    };
    let window = DrawWindow {
        height: 40,
        block: [13; 32],
        root: [8; 32],
        policy: policy.commitment()?,
        epoch: 5,
        seats: 2,
    };
    let mut recovered = [10u8; 40];
    recovered[32..].copy_from_slice(&1024u64.to_be_bytes());
    let row = |id: u8, endpoint: &str, authorized_id: u8, revoked: bool, response: &[u8]| {
        let pair = &devices[usize::from(authorized_id - 1)];
        let device = &pair.public_key;
        let selector = ApplicationGrantSelectorV1::novonet_self_device(
            CHAIN_ID,
            GENESIS,
            UcaIdentityIdV1::new(&format!("test-{authorized_id}")).unwrap(),
            device,
        );
        let grant = ApplicationGrantReceiptV1 {
            command_id: [authorized_id; 32],
            grant_id: selector.grant_id()?,
            issuer_key_ref: [13; 32],
            previous_revision: 0,
            revision: 1,
            revoked,
            not_before_height: 20,
            expires_at_height: 50,
        };
        let facts = DeviceFacts {
            selector: &selector,
            grant: &grant,
            revision: 1,
            platform_nullifier: [id; 32],
            voting_key: [id + 30; 32],
            endpoint: endpoint.parse().unwrap(),
        };
        let hour = ArchiveHour {
            certification: [22; 32],
            replica: [id; 32],
            beneficiary: [id + 1; 32],
            day: 4,
            hour: 9,
            through: window.height,
            block: [13; 32],
            archive_digest: if id == 9 { [11; 32] } else { [10; 32] },
            archive_bytes: if id == 10 { 1025 } else { 1024 },
            recovered_bytes: if id == 10 { 1025 } else { 1024 },
            qualified_seconds: 100,
            growth_bytes: 500,
            recovery_bytes: 200,
            available_bytes: 700,
            restore_ms: 90,
            maximum_restore_ms: 100,
        };
        let archive = matches!(id, 1 | 6 | 7 | 9 | 10);
        let mut work = ServiceCheck {
            assignment: [id + 60; 32],
            challenge: [id + 42; 32],
            witness: runtime.sha256_v1(&witness.public_key)?,
            assigned_device: selector.device,
            expected_result: runtime.sha256_v1(if archive {
                &recovered[..]
            } else {
                b"expected"
            })?,
            observed_device: device,
            observed_result: response,
            measured_height: 39,
            valid_until: 41,
            archive: archive.then_some(hour),
        };
        let statement = work.statement(&window, &facts)?;
        let proof = signer.sign(
            device,
            &pair.expanded_secret_key,
            &statement,
            RESPONSE_CONTEXT,
        )?;
        let receipt = signer.sign(
            &witness.public_key,
            &witness.expanded_secret_key,
            &statement,
            RECEIPT_CONTEXT,
        )?;
        if id == 4 {
            work.challenge[0] ^= 1;
        }
        if id == 5 {
            work.archive = Some(hour);
        }
        if id == 6 {
            work.archive = Some(ArchiveHour {
                recovered_bytes: 1023,
                ..hour
            });
        }
        if id == 7 {
            work.archive = Some(ArchiveHour {
                available_bytes: 699,
                ..hour
            });
        }
        let signatures = ServiceSignatures {
            response: &proof,
            witness_public: &witness.public_key,
            acceptance: if id == 8 { &proof } else { &receipt },
        };
        verify.check_draw_row(window, facts, work, signatures)
    };
    let mut rows = vec![
        row(1, "1.1.1.1:10", 1, false, &recovered)?,
        row(2, "1.1.1.1:20", 2, false, b"expected")?,
        row(3, "8.8.8.8:10", 3, false, b"expected")?,
    ];
    let mut day = Day {
        chain: CHAIN_ID,
        genesis: GENESIS,
        parent_root: window.root,
        policy: window.policy,
        day: 4,
        annual_limit: 100,
        cumulative_limit: 10,
        prior_in_year: 0,
        daily_limit: 10,
        actual: 0,
    };
    let credit = rows[0].archive_work(&day, &policy)?;
    assert_eq!(credit.weight, 204800);
    assert!(rows[1].archive_work(&day, &policy).is_err());
    let same = policy.review(
        &day,
        Service::Storage {
            replica: [1; 32],
            slot: 105,
            assigned_bytes: 1024,
            retrievable_bytes: 1024,
            eligible_seconds: 100,
        },
        [42; 32],
        [2; 32],
    )?;
    assert_eq!(credit.slice, same.slice);
    assert!(matches!(
        day.review(&[credit, same], &[], |_, _| Ok::<
            _,
            novovm_protocol::native_economics::contribution::ReviewError,
        >(false)),
        Err(novovm_protocol::native_economics::contribution::ReviewError::Replay)
    ));
    day.day += 1;
    assert!(rows[0].archive_work(&day, &policy).is_err());
    for id in 4..=10 {
        let response: &[u8] = if matches!(id, 6 | 7 | 9 | 10) {
            &recovered
        } else {
            b"expected"
        };
        let result = row(id, "1.1.1.1:10", 1, false, response);
        if id >= 9 {
            assert_eq!(
                result.err().unwrap().to_string(),
                "archive accounting differs from recovered content"
            );
        } else {
            assert!(result.is_err());
        }
    }
    assert!(runtime.prepare_draw(&window, &rows[..2]).is_err());
    rows.sort_by(|a, b| a.order_key().cmp(b.order_key()));
    let index = runtime.prepare_draw(&window, &rows)?;
    assert!(index.replay([1; 32], [77; 32]).is_err());
    let picked = index.replay(index.commitment(), [77; 32])?;
    assert_ne!(
        rows[picked[0] as usize].fields[..32],
        rows[picked[1] as usize].fields[..32]
    );
    let reopened = runtime.prepare_draw(&window, &rows)?;
    assert_eq!(picked, reopened.replay(index.commitment(), [77; 32])?);
    // Same assignments, voting keys, hardware tags and address groups. A
    // different pair of valid device signatures cannot replace the roster.
    let mut swapped = vec![
        row(1, "1.1.1.1:10", 2, false, &recovered)?,
        row(2, "1.1.1.1:20", 1, false, b"expected")?,
        row(3, "8.8.8.8:10", 3, false, b"expected")?,
    ];
    swapped.sort_by(|a, b| a.order_key().cmp(b.order_key()));
    assert!(rows.iter().zip(&swapped).all(|(a, b)| a.fields == b.fields));
    let changed = runtime.prepare_draw(&window, &swapped)?;
    assert!(changed.replay(index.commitment(), [77; 32]).is_err());
    let other = swapped[1].device;
    swapped[0].fields[64..96].copy_from_slice(&other);
    assert!(runtime.prepare_draw(&window, &swapped).is_err());
    assert!(row(1, "1.1.1.1:10", 1, false, b"wrong").is_err());
    assert!(row(1, "10.0.0.1:10", 1, false, &recovered).is_err());
    assert!(row(1, "1.1.1.1:10", 1, true, &recovered).is_err());
    let mut reused = vec![
        row(1, "1.1.1.1:10", 1, false, &recovered)?,
        row(3, "8.8.8.8:10", 1, false, b"expected")?,
    ];
    reused.sort_by(|a, b| a.order_key().cmp(b.order_key()));
    assert!(runtime.prepare_draw(&window, &reused).is_err());
    Ok(())
}
