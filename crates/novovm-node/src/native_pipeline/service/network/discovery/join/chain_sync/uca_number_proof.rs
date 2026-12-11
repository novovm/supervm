//! A public, two-way number binding at the same certified root as a private UCA authority proof.
use super::*;
use crate::native_pipeline::{
    business::uca_number::{
        identity_number_key, identity_origin_key, number_identity_key, origin_identity_key,
    },
    state::{
        frontier::{CaptureBudget, DeclaredAccess, OwnedStateInput},
        tree::StateNodeReader,
    },
};

use novovm_protocol::uca_number::UcaOriginV1;
use serde::de::DeserializeOwned;

pub use super::published::{
    fetch_origin_proof_installed, fetch_origin_proof_with_identity, publish_origin_proof_installed,
};
pub use super::work::{
    check_uca_network_device, dispatch_uca_proofs, probe_uca_proof_workers, run_uca_proof_worker,
    uca_network_device_selector, uca_proof_peer_identity,
};

#[path = "uca_number_encoding.rs"]
mod encoding;
#[path = "uca_origin_review.rs"]
pub mod owner_review;
pub(super) use encoding::PublicNumber;

// Two read-only paths in a 256-bit Patricia tree. A successful capture contains
// only the two public value leaves and branches with opaque sibling hashes.
const BUDGET: CaptureBudget = CaptureBudget {
    keys: 2,
    nodes: 2 * 257,
    bytes: 2 * 257 * 99 + 2 * (35 + 128),
};
const MAX_BINDING_BYTES: usize = 128 * 1024;
pub const MAX_UCA_NUMBER_PROOF_BYTES: usize =
    12 + MAX_UCA_AUTHORITY_PROOF_BYTES + MAX_BINDING_BYTES;

#[derive(Debug)]
pub struct VerifiedUcaNumber<N> {
    pub number: N,
    pub authority: UcaAuthorityStatementV1,
}

pub type VerifiedUcaNumberV1 = VerifiedUcaNumber<u64>;
pub type VerifiedUcaOriginV1 = VerifiedUcaNumber<UcaOriginV1>;

struct Binding<'a, N> {
    chain: u64,
    genesis: &'a [u8; 32],
    identity: &'a str,
    number: N,
}

impl<'a, N: PublicNumber> Binding<'a, N> {
    fn authority(claim: &'a UcaAuthorityClaimV1, number: N) -> Self {
        let (chain, genesis, identity) = match claim {
            UcaAuthorityClaimV1::Registration(i) => (i.chain_id, &i.genesis, i.identity.as_str()),
            UcaAuthorityClaimV1::DeviceGrant { selector: s, .. } => {
                (s.chain_id, &s.genesis, s.identity.as_str())
            }
        };
        Self {
            chain,
            genesis,
            identity,
            number,
        }
    }

    fn declarations(&self) -> Result<[DeclaredAccess; 2]> {
        let keys = [
            N::forward(self.chain, self.genesis, self.identity)?,
            self.number.reverse(self.chain, self.genesis)?,
        ];
        Ok(keys.map(|key| DeclaredAccess {
            key,
            may_put: false,
            may_delete: false,
        }))
    }

    fn match_values(&self, input: &OwnedStateInput, keys: &[DeclaredAccess; 2]) -> Result<()> {
        ensure!(
            input.read(&keys[0].key)?.as_deref() == Some(self.number.bytes().as_ref())
                && input.read(&keys[1].key)?.as_deref() == Some(self.identity.as_bytes()),
            "UCA number and identity do not own both mappings at the certified root"
        );
        Ok(())
    }

    fn capture(&self, root: [u8; 32], provider: &dyn StateNodeReader) -> Result<Vec<u8>> {
        let keys = self.declarations()?;
        let public = OwnedStateInput::capture(provider, root, &keys, BUDGET)?;
        self.match_values(&public, &keys)?;
        public.encode_witness(BUDGET)
    }

    fn verify(&self, root: [u8; 32], wire: &[u8]) -> Result<()> {
        let keys = self.declarations()?;
        let public = OwnedStateInput::from_witness(root, &keys, wire, BUDGET)?;
        self.match_values(&public, &keys)
    }
}

pub(super) fn capture<N: PublicNumber>(
    statement: &UcaAuthorityStatementV1,
    number: N,
    provider: &dyn StateNodeReader,
) -> Result<Vec<u8>> {
    number.check_height(statement.height)?;
    Binding::authority(&statement.claim, number).capture(statement.state_root, provider)
}

pub(super) fn check_mapping<N: PublicNumber>(
    statement: &UcaAuthorityStatementV1,
    number: N,
    wire: &[u8],
) -> Result<()> {
    number.check_height(statement.height)?;
    Binding::authority(&statement.claim, number).verify(statement.state_root, wire)
}

fn frame(magic: &[u8; 8], certified: &[u8], binding: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        !binding.is_empty() && binding.len() <= MAX_BINDING_BYTES,
        "UCA number binding size"
    );
    let mut out = Vec::with_capacity(12 + certified.len() + binding.len());
    out.extend_from_slice(magic);
    out.extend_from_slice(&u32::try_from(certified.len())?.to_be_bytes());
    out.extend_from_slice(certified);
    out.extend_from_slice(binding);
    Ok(out)
}

fn unframe<'a>(
    bytes: &'a [u8],
    magic: &[u8; 8],
    max_certified: usize,
) -> Result<(&'a [u8], &'a [u8])> {
    ensure!(
        (12..=12 + max_certified + MAX_BINDING_BYTES).contains(&bytes.len())
            && bytes.starts_with(magic),
        "invalid portable UCA number proof"
    );
    let size = u32::from_be_bytes(bytes[8..12].try_into()?) as usize;
    ensure!(
        (1..=max_certified).contains(&size) && size < bytes.len() - 12,
        "invalid UCA authority proof size in number proof"
    );
    let (authority, binding) = bytes[12..].split_at(size);
    ensure!(
        binding.len() <= MAX_BINDING_BYTES,
        "UCA number binding size"
    );
    Ok((authority, binding))
}

pub(super) fn encode<N: PublicNumber>(authority: &[u8], binding: &[u8]) -> Result<Vec<u8>> {
    frame(N::AUTHORITY, authority, binding)
}

pub(super) fn split<N: PublicNumber>(bytes: &[u8]) -> Result<(&[u8], &[u8])> {
    unframe(bytes, N::AUTHORITY, MAX_UCA_AUTHORITY_PROOF_BYTES)
}

impl InstalledUcaAuthority {
    pub fn prove_origin(
        &mut self,
        review: &UcaAuthorityReviewV1,
        origin: UcaOriginV1,
    ) -> Result<Vec<u8>> {
        self.prove_selected(review, Some(origin))
    }
    pub fn verify_origin(
        &mut self,
        review: &UcaAuthorityReviewV1,
        origin: UcaOriginV1,
        bytes: &[u8],
    ) -> Result<VerifiedUcaOriginV1> {
        let authority = self.verify_selected(review, Some(origin), bytes)?;
        Ok(VerifiedUcaOriginV1 {
            number: origin,
            authority,
        })
    }
    /// Use the finalized snapshot owning the existing registration or device grant.
    pub fn prove_number(&mut self, review: &UcaAuthorityReviewV1, number: u64) -> Result<Vec<u8>> {
        self.prove_selected(review, Some(number))
    }

    /// Supply the expected number and review from the relying party. Verification
    /// checks finality, local freshness and high-water marks on the normal path.
    pub fn verify_number(
        &mut self,
        review: &UcaAuthorityReviewV1,
        number: u64,
        bytes: &[u8],
    ) -> Result<VerifiedUcaNumberV1> {
        let authority = self.verify_selected(review, Some(number), bytes)?;
        Ok(VerifiedUcaNumberV1 { number, authority })
    }
}

pub fn prove_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    number: u64,
    output: &Path,
) -> Result<serde_json::Value> {
    prove_file(
        profile,
        profile_sha256,
        review,
        review_sha256,
        Some(number),
        output,
    )
}

pub fn prove_origin_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    number: UcaOriginV1,
    output: &Path,
) -> Result<serde_json::Value> {
    prove_file(
        profile,
        profile_sha256,
        review,
        review_sha256,
        Some(number),
        output,
    )
}

pub fn verify_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    number: u64,
    proof: &Path,
) -> Result<serde_json::Value> {
    verify_number_file(
        profile,
        profile_sha256,
        review,
        review_sha256,
        number,
        proof,
    )
}
pub fn verify_origin_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    number: UcaOriginV1,
    proof: &Path,
) -> Result<serde_json::Value> {
    verify_number_file(
        profile,
        profile_sha256,
        review,
        review_sha256,
        number,
        proof,
    )
}
fn verify_number_file<N: PublicNumber>(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    number: N,
    proof: &Path,
) -> Result<serde_json::Value> {
    let review = read_review(review, review_sha256)?;
    let bytes = read_cache_file(proof, MAX_UCA_NUMBER_PROOF_BYTES)?;
    let authority = InstalledUcaAuthority::open(profile, profile_sha256)?.verify_selected(
        &review,
        Some(number),
        &bytes,
    )?;
    Ok(report(&authority, &bytes, Some(number)))
}

pub const MAX_UCA_NUMBER_MAPPING_BYTES: usize =
    12 + finalized_header::MAX_BYTES + MAX_BINDING_BYTES;

/// Pins selected by the relying party for a public mapping, including legacy genesis identities.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NumberMappingReview<N> {
    pub height: NonZeroU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_ms: Option<NonZeroU64>,
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub identity: novovm_protocol::native_query::UcaIdentityIdV1,
    /// Omit to discover the number from the authenticated forward and reverse entries.
    pub number: Option<N>,
}

/// Read-only authenticated map entry. Using a key or a grant requires its own authority proof.
#[derive(Debug)]
pub struct VerifiedNumberMapping<N> {
    pub height: u64,
    pub block_hash: [u8; 32],
    pub state_root: [u8; 32],
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub identity: novovm_protocol::native_query::UcaIdentityIdV1,
    pub number: N,
}

pub type UcaNumberMappingReviewV1 = NumberMappingReview<u64>;
/// Relying party pins for a finalized-position number. Omit origin to discover it.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UcaOriginMappingReviewV1 {
    pub height: NonZeroU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_ms: Option<NonZeroU64>,
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub identity: novovm_protocol::native_query::UcaIdentityIdV1,
    pub origin: Option<UcaOriginV1>,
}
impl From<UcaOriginMappingReviewV1> for NumberMappingReview<UcaOriginV1> {
    fn from(review: UcaOriginMappingReviewV1) -> Self {
        Self {
            height: review.height,
            max_age_ms: review.max_age_ms,
            chain_id: review.chain_id,
            genesis: review.genesis,
            identity: review.identity,
            number: review.origin,
        }
    }
}
pub type VerifiedUcaNumberMappingV1 = VerifiedNumberMapping<u64>;
pub type VerifiedUcaOriginMappingV1 = VerifiedNumberMapping<UcaOriginV1>;

impl<N: Copy> NumberMappingReview<N> {
    fn evidence_policy(&self) -> super::EvidencePolicy {
        self.max_age_ms
            .map_or(super::EvidencePolicy::Historical, |age| {
                super::EvidencePolicy::Current(Some(age))
            })
    }

    fn binding(&self, number: N) -> Binding<'_, N> {
        Binding {
            chain: self.chain_id,
            genesis: &self.genesis,
            identity: self.identity.as_str(),
            number,
        }
    }
    fn head(&self, sdk: &InstalledUcaAuthority, header: &[u8]) -> Result<AcceptedHead> {
        sdk.certified_head(
            (self.chain_id, self.genesis),
            self.height,
            self.evidence_policy(),
            header,
        )
    }
    fn verified(&self, point: ParentPoint, number: N) -> VerifiedNumberMapping<N> {
        VerifiedNumberMapping {
            height: point.height,
            block_hash: point.block_hash,
            state_root: point.state_root,
            chain_id: self.chain_id,
            genesis: self.genesis,
            identity: self.identity.clone(),
            number,
        }
    }
}

impl InstalledUcaAuthority {
    pub fn prove_number_mapping(&mut self, review: &UcaNumberMappingReviewV1) -> Result<Vec<u8>> {
        self.prove_mapping(review)
    }
    pub fn prove_origin_mapping(&mut self, review: &UcaOriginMappingReviewV1) -> Result<Vec<u8>> {
        self.prove_mapping::<UcaOriginV1>(&review.clone().into())
    }
    fn prove_mapping<N: PublicNumber>(
        &mut self,
        review: &NumberMappingReview<N>,
    ) -> Result<Vec<u8>> {
        let header = self.local_header(review.height)?;
        let certified = review.head(self, &header)?;
        let provider = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let root = certified.point.state_root;
        let number = if let Some(expected) = review.number {
            expected
        } else {
            let key = N::forward(review.chain_id, &review.genesis, review.identity.as_str())?;
            let value =
                crate::native_pipeline::state::tree::read_state_value(&provider, root, &key)?
                    .context("no finalized UCA number for identity")?;
            N::decode(&value).context("invalid finalized UCA number value")?
        };
        number.check_height(certified.point.height)?;
        let inclusion = review.binding(number).capture(root, &provider)?;
        let mut mapping = Vec::with_capacity(N::WIDTH + inclusion.len());
        mapping.extend_from_slice(number.bytes().as_ref());
        mapping.extend_from_slice(&inclusion);
        let bytes = frame(N::MAPPING, &header, &mapping)?;
        let policy = review.evidence_policy();
        self.confirm_fresh_head(certified, policy, &header)?;
        if policy.current() {
            self.last_accepted = Some(certified);
        }
        Ok(bytes)
    }

    pub fn verify_number_mapping(
        &mut self,
        review: &UcaNumberMappingReviewV1,
        bytes: &[u8],
    ) -> Result<VerifiedUcaNumberMappingV1> {
        self.verify_mapping(review, bytes)
    }
    pub fn verify_origin_mapping(
        &mut self,
        review: &UcaOriginMappingReviewV1,
        bytes: &[u8],
    ) -> Result<VerifiedUcaOriginMappingV1> {
        self.verify_mapping(&review.clone().into(), bytes)
    }
    fn verify_mapping<N: PublicNumber>(
        &mut self,
        review: &NumberMappingReview<N>,
        bytes: &[u8],
    ) -> Result<VerifiedNumberMapping<N>> {
        let (header, number, mapping) = mapping_parts::<N>(bytes)?;
        number.check_height(review.height.get())?;
        ensure!(
            review.number.is_none_or(|expected| number == expected),
            "unexpected UCA number"
        );
        let certified = review.head(self, header)?;
        review
            .binding(number)
            .verify(certified.point.state_root, mapping)?;
        let policy = review.evidence_policy();
        self.confirm_fresh_head(certified, policy, header)?;
        if policy.current() {
            self.last_accepted = Some(certified);
        }
        Ok(review.verified(certified.point, number))
    }
}

fn mapping_parts<N: PublicNumber>(bytes: &[u8]) -> Result<(&[u8], N, &[u8])> {
    let (header, body) = unframe(bytes, N::MAPPING, finalized_header::MAX_BYTES)?;
    ensure!(body.len() > N::WIDTH, "missing UCA number inclusion");
    Ok((header, N::decode(&body[..N::WIDTH])?, &body[N::WIDTH..]))
}

fn mapping_report<N: PublicNumber>(
    mapping: &VerifiedNumberMapping<N>,
    bytes: &[u8],
) -> serde_json::Value {
    let mut report = serde_json::json!({
        "verification":"independent_uca_finalized_number_mapping", "proof_scheme":"novovm_dual_patricia_inclusion_v1",
        "chain_id": mapping.chain_id, "genesis":hex(&mapping.genesis),
        "identity":mapping.identity.as_str(), "height":mapping.height,
        "block_hash":hex(&mapping.block_hash),"state_root":hex(&mapping.state_root),
        "proof_sha256":format!("{:x}",Sha256::digest(bytes))
    });
    mapping.number.add_to_report(&mut report);
    report
}

pub fn prove_mapping_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    output: &Path,
) -> Result<serde_json::Value> {
    prove_mapping_file::<u64>(profile, profile_sha256, review, review_sha256, output)
}
pub fn prove_origin_mapping_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    output: &Path,
) -> Result<serde_json::Value> {
    prove_mapping_file::<UcaOriginV1>(profile, profile_sha256, review, review_sha256, output)
}
fn prove_mapping_file<N: PublicNumber>(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    output: &Path,
) -> Result<serde_json::Value> {
    let review: NumberMappingReview<N> = read_review::<N::Review>(review, review_sha256)?.into();
    let mut sdk = InstalledUcaAuthority::open(profile, profile_sha256)?;
    let bytes = sdk.prove_mapping(&review)?;
    let file = staged_proof_file(output, &bytes)?;
    let mapping = sdk.verify_mapping(&review, &bytes)?;
    file.persist_noclobber(output)?;
    Ok(mapping_report(&mapping, &bytes))
}

pub fn verify_mapping_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    proof: &Path,
) -> Result<serde_json::Value> {
    verify_mapping_file::<u64>(profile, profile_sha256, review, review_sha256, proof)
}
pub fn verify_origin_mapping_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    proof: &Path,
) -> Result<serde_json::Value> {
    verify_mapping_file::<UcaOriginV1>(profile, profile_sha256, review, review_sha256, proof)
}
fn verify_mapping_file<N: PublicNumber>(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    proof: &Path,
) -> Result<serde_json::Value> {
    let review: NumberMappingReview<N> = read_review::<N::Review>(review, review_sha256)?.into();
    let bytes = read_cache_file(proof, MAX_UCA_NUMBER_MAPPING_BYTES)?;
    let mapping =
        InstalledUcaAuthority::open(profile, profile_sha256)?.verify_mapping(&review, &bytes)?;
    Ok(mapping_report(&mapping, &bytes))
}

/// Submit a portable number object on the existing application lane.
pub fn prepare_transfer(
    bytes: Vec<u8>,
    lane_domain: [u8; 32],
    lane_max_bytes: usize,
    fragment_profile: FragmentProfile,
) -> Result<OutgoingMessage> {
    let bound = if bytes.starts_with(UcaOriginV1::MAPPING) {
        mapping_parts::<UcaOriginV1>(&bytes)?;
        MAX_UCA_NUMBER_MAPPING_BYTES
    } else if bytes.starts_with(u64::MAPPING) {
        mapping_parts::<u64>(&bytes)?;
        MAX_UCA_NUMBER_MAPPING_BYTES
    } else {
        let (authority, _) = if bytes.starts_with(UcaOriginV1::AUTHORITY) {
            split::<UcaOriginV1>(&bytes)?
        } else {
            split::<u64>(&bytes)?
        };
        decode_proof(authority)?;
        MAX_UCA_NUMBER_PROOF_BYTES
    };
    OutgoingMessage::with_profile(
        lane_domain,
        bytes,
        lane_max_bytes.min(bound),
        fragment_profile,
    )
}

impl InstalledUcaAuthority {
    pub fn verify_transferred_origin(
        &mut self,
        review: &UcaAuthorityReviewV1,
        origin: UcaOriginV1,
        message: CompletedMessage,
    ) -> Result<VerifiedUcaOriginV1> {
        self.verify_origin(
            review,
            origin,
            &collect_bounded_chunks(message, MAX_UCA_NUMBER_PROOF_BYTES)?,
        )
    }
    pub fn verify_transferred_origin_mapping(
        &mut self,
        review: &UcaOriginMappingReviewV1,
        message: CompletedMessage,
    ) -> Result<VerifiedUcaOriginMappingV1> {
        self.verify_origin_mapping(
            review,
            &collect_bounded_chunks(message, MAX_UCA_NUMBER_MAPPING_BYTES)?,
        )
    }
    pub fn verify_transferred_number(
        &mut self,
        review: &UcaAuthorityReviewV1,
        number: u64,
        message: CompletedMessage,
    ) -> Result<VerifiedUcaNumberV1> {
        self.verify_number(
            review,
            number,
            &collect_bounded_chunks(message, MAX_UCA_NUMBER_PROOF_BYTES)?,
        )
    }

    pub fn verify_transferred_number_mapping(
        &mut self,
        review: &UcaNumberMappingReviewV1,
        message: CompletedMessage,
    ) -> Result<VerifiedUcaNumberMappingV1> {
        self.verify_number_mapping(
            review,
            &collect_bounded_chunks(message, MAX_UCA_NUMBER_MAPPING_BYTES)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pipeline::state::tree::{empty_root, stage_state_update, StateChange};
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Nodes(BTreeMap<[u8; 32], Vec<u8>>);
    impl StateNodeReader for Nodes {
        fn read_node(&self, hash: &[u8; 32]) -> Result<Option<Vec<u8>>> {
            Ok(self.0.get(hash).cloned())
        }
    }

    #[test]
    fn public_number_requires_both_exact_mappings_under_one_root() -> Result<()> {
        check_inclusion(100_000_000_007u64, 100_000_000_008)?;
        check_inclusion(
            UcaOriginV1 {
                height: 0,
                index: 7,
            },
            UcaOriginV1 {
                height: 0,
                index: 8,
            },
        )?;
        check_inclusion(
            UcaOriginV1 {
                height: u64::MAX,
                index: 0,
            },
            UcaOriginV1 {
                height: u64::MAX,
                index: 1,
            },
        )?;
        Ok(())
    }
    fn check_inclusion<N: PublicNumber>(number: N, wrong_number: N) -> Result<()> {
        let binding = Binding {
            chain: 781,
            genesis: &[3; 32],
            identity: "legacy.genesis",
            number,
        };
        let keys = binding.declarations()?;
        let unexported = b"unrelated private account data";
        let changes = [
            StateChange::Put {
                key: keys[0].key.clone(),
                value: binding.number.bytes().as_ref().to_vec(),
            },
            StateChange::Put {
                key: keys[1].key.clone(),
                value: binding.identity.as_bytes().to_vec(),
            },
            StateChange::Put {
                key: b"unrelated".to_vec(),
                value: unexported.to_vec(),
            },
        ];
        let mut db = Nodes::default();
        let applied = stage_state_update(&db, empty_root(), &changes)?;
        db.0.extend(applied.nodes().clone());
        let root = applied.root();
        let wire = binding.capture(root, &db)?;
        binding.verify(root, &wire)?;
        assert!(!wire.windows(unexported.len()).any(|v| v == unexported));
        for other in [
            Binding {
                number: wrong_number,
                ..binding
            },
            Binding {
                identity: "different.genesis",
                ..binding
            },
            Binding {
                chain: 782,
                ..binding
            },
            Binding {
                genesis: &[4; 32],
                ..binding
            },
        ] {
            assert!(other.verify(root, &wire).is_err());
        }
        let update = stage_state_update(
            &db,
            root,
            &[StateChange::Put {
                key: keys[1].key.clone(),
                value: b"different.genesis".to_vec(),
            }],
        )?;
        db.0.extend(update.nodes().clone());
        assert!(binding.verify(update.root(), &wire).is_err());
        assert!(binding.capture(update.root(), &db).is_err());
        let reverse_missing = stage_state_update(
            &db,
            root,
            &[StateChange::Delete {
                key: keys[1].key.clone(),
            }],
        )?;
        db.0.extend(reverse_missing.nodes().clone());
        assert!(binding.capture(reverse_missing.root(), &db).is_err());
        let mut tampered = wire.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(binding.verify(root, &tampered).is_err());
        let mut trailing = wire;
        trailing.push(0);
        assert!(binding.verify(root, &trailing).is_err());
        Ok(())
    }

    #[test]
    fn position_proofs_reject_other_versions_and_impossible_heights() -> Result<()> {
        let origin = UcaOriginV1 {
            height: u64::MAX,
            index: u32::MAX,
        };
        let mut body = origin.to_bytes().to_vec();
        body.push(1);
        let public = frame(UcaOriginV1::MAPPING, b"header", &body)?;
        let (_, decoded, inclusion) = mapping_parts::<UcaOriginV1>(&public)?;
        assert_eq!(decoded, origin);
        assert_eq!(inclusion, &[1]);
        let full = encode::<UcaOriginV1>(b"authority", inclusion)?;
        assert!(split::<u64>(&full).is_err());
        assert!(split::<UcaOriginV1>(&encode::<u64>(b"authority", inclusion)?).is_err());
        assert!(mapping_parts::<u64>(&public).is_err());
        assert!(mapping_parts::<UcaOriginV1>(&frame(u64::MAPPING, b"header", &body)?).is_err());
        assert!(split::<UcaOriginV1>(&public).is_err());
        assert!(mapping_parts::<UcaOriginV1>(&full).is_err());
        assert!(origin.check_height(u64::MAX - 1).is_err());
        assert!(UcaOriginV1 {
            height: 0,
            index: 0
        }
        .check_height(1)
        .is_ok());
        let mut report = serde_json::json!({});
        origin.add_to_report(&mut report);
        assert_eq!(
            report["uca_number"].as_str(),
            Some(origin.to_string().as_str())
        );
        assert_eq!(report["origin"]["index"], u32::MAX);
        assert_eq!(report["origin"]["height"], u64::MAX);
        Ok(())
    }

    #[test]
    fn public_mapping_and_private_authority_envelopes_have_distinct_consumers() -> Result<()> {
        let n = 100_000_000_001u64;
        let mut body = n.to_be_bytes().to_vec();
        body.extend_from_slice(b"binding");
        let mapping = frame(u64::MAPPING, b"public header", &body)?;
        let full = encode::<u64>(b"authority envelope", b"public mapping")?;
        let (header, decoded, wire) = mapping_parts::<u64>(&mapping)?;
        assert_eq!(
            (header, decoded, wire),
            (b"public header".as_slice(), n, b"binding".as_slice())
        );
        assert!(split::<u64>(&mapping).is_err());
        assert!(decode_proof(&mapping).is_err());
        assert!(mapping_parts::<u64>(&full).is_err());
        assert!(mapping_parts::<u64>(&mapping[..18]).is_err());
        assert!(unframe(&mapping, u64::MAPPING, 1).is_err());
        Ok(())
    }
}
