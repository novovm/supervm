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

type Id = [u8; 32];

/// The finalized state pins the epoch, draw size and eligibility policy before
/// any entropy is available. One window can serve many transactions.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DrawWindow {
    pub height: u64,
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
    pub fn check_draw_row(
        &self,
        window: DrawWindow,
        facts: DeviceFacts<'_>,
        work: ServiceCheck<'_>,
    ) -> Result<EligibilityRow> {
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
        Ok(EligibilityRow {
            window,
            device: facts.selector.device,
            fields,
        })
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
                && window.policy != [0; 32]
                && window.height != 0
                && (1..=rows.len()).contains(&window.seats),
            "invalid draw window"
        );
        let mut bytes = b"NOVONET/validator-roster/v1\0".to_vec();
        bytes.extend_from_slice(&CHAIN_ID.to_be_bytes());
        for field in [&GENESIS, &PROTOCOL, &window.root, &window.policy] {
            bytes.extend_from_slice(field);
        }
        for number in [window.height, window.epoch, window.seats as u64] {
            bytes.extend_from_slice(&number.to_be_bytes());
        }
        let context = self.sha256_v1(&bytes)?;
        let mut encoded = Vec::new();
        encoded.try_reserve_exact(rows.len())?;
        // One authorized NOVONET transport cannot represent several platforms.
        let mut devices = std::collections::HashSet::new();
        devices.try_reserve(rows.len())?;
        for row in rows {
            ensure!(row.window == *window, "mixed eligibility windows");
            ensure!(devices.insert(&row.device), "duplicate NOVONET device");
            encoded.push(row.fields);
        }
        drop(devices);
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
    let window = DrawWindow {
        height: 40,
        root: [8; 32],
        policy: [9; 32],
        epoch: 5,
        seats: 2,
    };
    let row = |id: u8, endpoint: &str, authorized_id: u8, revoked: bool, response: &[u8]| {
        let device = vec![authorized_id; novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES];
        let selector = ApplicationGrantSelectorV1::novonet_self_device(
            CHAIN_ID,
            GENESIS,
            UcaIdentityIdV1::new(&format!("test-{authorized_id}")).unwrap(),
            &device,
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
        runtime.check_draw_row(
            window,
            DeviceFacts {
                selector: &selector,
                grant: &grant,
                revision: 1,
                platform_nullifier: [id; 32],
                voting_key: [id + 30; 32],
                endpoint: endpoint.parse().unwrap(),
            },
            ServiceCheck {
                assignment: [id + 60; 32],
                assigned_device: selector.device,
                expected_result: runtime.sha256_v1(b"expected")?,
                observed_device: &device,
                observed_result: response,
                measured_height: 39,
                valid_until: 41,
            },
        )
    };
    let mut rows = vec![
        row(1, "1.1.1.1:10", 1, false, b"expected")?,
        row(2, "1.1.1.1:20", 2, false, b"expected")?,
        row(3, "8.8.8.8:10", 3, false, b"expected")?,
    ];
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
    assert!(row(1, "1.1.1.1:10", 1, false, b"wrong").is_err());
    assert!(row(1, "10.0.0.1:10", 1, false, b"expected").is_err());
    assert!(row(1, "1.1.1.1:10", 1, true, b"expected").is_err());
    let mut reused = vec![
        row(1, "1.1.1.1:10", 1, false, b"expected")?,
        row(3, "8.8.8.8:10", 1, false, b"expected")?,
    ];
    reused.sort_by(|a, b| a.order_key().cmp(b.order_key()));
    assert!(runtime.prepare_draw(&window, &reused).is_err());
    Ok(())
}
