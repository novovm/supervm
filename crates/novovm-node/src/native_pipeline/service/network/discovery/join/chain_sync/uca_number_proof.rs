//! A public, two-way number binding at the same certified root as a private UCA authority proof.
use super::*;
use crate::native_pipeline::{
    business::uca_number::{identity_number_key, number_identity_key},
    state::{
        frontier::{CaptureBudget, DeclaredAccess, OwnedStateInput},
        tree::StateNodeReader,
    },
};

const MAGIC: &[u8; 8] = b"NVUCAN01";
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
pub struct VerifiedUcaNumberV1 {
    pub number: u64,
    pub authority: UcaAuthorityStatementV1,
}

struct Binding<'a> {
    chain: u64,
    genesis: &'a [u8; 32],
    identity: &'a str,
    number: u64,
}

impl<'a> Binding<'a> {
    fn authority(claim: &'a UcaAuthorityClaimV1, number: u64) -> Self {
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
            identity_number_key(self.chain, self.genesis, self.identity)?,
            number_identity_key(self.chain, self.genesis, self.number)?,
        ];
        Ok(keys.map(|key| DeclaredAccess {
            key,
            may_put: false,
            may_delete: false,
        }))
    }

    fn match_values(&self, input: &OwnedStateInput, keys: &[DeclaredAccess; 2]) -> Result<()> {
        ensure!(
            input.read(&keys[0].key)?.as_deref() == Some(self.number.to_be_bytes().as_slice())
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

pub(super) fn capture(
    statement: &UcaAuthorityStatementV1,
    number: u64,
    provider: &dyn StateNodeReader,
) -> Result<Vec<u8>> {
    Binding::authority(&statement.claim, number).capture(statement.state_root, provider)
}

pub(super) fn check_mapping(
    statement: &UcaAuthorityStatementV1,
    number: u64,
    wire: &[u8],
) -> Result<()> {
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

pub(super) fn encode(authority: &[u8], binding: &[u8]) -> Result<Vec<u8>> {
    frame(MAGIC, authority, binding)
}

pub(super) fn split(bytes: &[u8]) -> Result<(&[u8], &[u8])> {
    unframe(bytes, MAGIC, MAX_UCA_AUTHORITY_PROOF_BYTES)
}

impl InstalledUcaAuthority {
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

pub fn verify_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    number: u64,
    proof: &Path,
) -> Result<serde_json::Value> {
    let review = read_review(review, review_sha256)?;
    let bytes = read_cache_file(proof, MAX_UCA_NUMBER_PROOF_BYTES)?;
    let verified = InstalledUcaAuthority::open(profile, profile_sha256)?
        .verify_number(&review, number, &bytes)?;
    Ok(report(&verified.authority, &bytes, Some(verified.number)))
}

const MAPPING_MAGIC: &[u8; 8] = b"NVUCAM01";
pub const MAX_UCA_NUMBER_MAPPING_BYTES: usize =
    12 + finalized_header::MAX_BYTES + MAX_BINDING_BYTES;

/// Pins selected by the relying party for a public mapping, including legacy genesis identities.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UcaNumberMappingReviewV1 {
    pub height: NonZeroU64,
    pub max_age_ms: NonZeroU64,
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub identity: novovm_protocol::native_query::UcaIdentityIdV1,
    /// Omit to discover the number from the authenticated forward and reverse entries.
    pub number: Option<u64>,
}

/// Read-only authenticated map entry. Using a key or a grant requires its own authority proof.
#[derive(Debug)]
pub struct VerifiedUcaNumberMappingV1 {
    pub height: u64,
    pub block_hash: [u8; 32],
    pub state_root: [u8; 32],
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub identity: novovm_protocol::native_query::UcaIdentityIdV1,
    pub number: u64,
}

impl UcaNumberMappingReviewV1 {
    fn binding(&self, number: u64) -> Binding<'_> {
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
            self.max_age_ms,
            header,
        )
    }
    fn verified(&self, point: ParentPoint, number: u64) -> VerifiedUcaNumberMappingV1 {
        VerifiedUcaNumberMappingV1 {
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
        let header = self.local_header(review.height)?;
        let certified = review.head(self, &header)?;
        let provider = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let root = certified.point.state_root;
        let number = if let Some(expected) = review.number {
            expected
        } else {
            let key =
                identity_number_key(review.chain_id, &review.genesis, review.identity.as_str())?;
            let value =
                crate::native_pipeline::state::tree::read_state_value(&provider, root, &key)?
                    .context("no finalized UCA number for identity")?;
            u64::from_be_bytes(
                value
                    .as_slice()
                    .try_into()
                    .context("invalid finalized UCA number value")?,
            )
        };
        let inclusion = review.binding(number).capture(root, &provider)?;
        let mut mapping = Vec::with_capacity(8 + inclusion.len());
        mapping.extend_from_slice(&number.to_be_bytes());
        mapping.extend_from_slice(&inclusion);
        let bytes = frame(MAPPING_MAGIC, &header, &mapping)?;
        self.last_accepted = Some(review.head(self, &header)?);
        Ok(bytes)
    }

    pub fn verify_number_mapping(
        &mut self,
        review: &UcaNumberMappingReviewV1,
        bytes: &[u8],
    ) -> Result<VerifiedUcaNumberMappingV1> {
        let (header, number, mapping) = mapping_parts(bytes)?;
        ensure!(
            review.number.is_none_or(|expected| number == expected),
            "unexpected UCA number"
        );
        let certified = review.head(self, header)?;
        review
            .binding(number)
            .verify(certified.point.state_root, mapping)?;
        let accepted = review.head(self, header)?;
        self.last_accepted = Some(accepted);
        Ok(review.verified(accepted.point, number))
    }
}

fn mapping_parts(bytes: &[u8]) -> Result<(&[u8], u64, &[u8])> {
    let (header, body) = unframe(bytes, MAPPING_MAGIC, finalized_header::MAX_BYTES)?;
    ensure!(body.len() > 8, "missing UCA number inclusion");
    Ok((
        header,
        u64::from_be_bytes(body[..8].try_into()?),
        &body[8..],
    ))
}

fn mapping_report(mapping: &VerifiedUcaNumberMappingV1, bytes: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "verification":"independent_uca_finalized_number_mapping", "proof_scheme":"novovm_dual_patricia_inclusion_v1",
        "chain_id": mapping.chain_id, "genesis":hex(&mapping.genesis),
        "identity":mapping.identity.as_str(), "uca_number":mapping.number, "height":mapping.height,
        "block_hash":hex(&mapping.block_hash),"state_root":hex(&mapping.state_root),
        "proof_sha256":format!("{:x}",Sha256::digest(bytes))
    })
}

pub fn prove_mapping_installed(
    profile: &Path,
    profile_sha256: &str,
    review: &Path,
    review_sha256: &str,
    output: &Path,
) -> Result<serde_json::Value> {
    let review: UcaNumberMappingReviewV1 = read_review(review, review_sha256)?;
    let mut sdk = InstalledUcaAuthority::open(profile, profile_sha256)?;
    let bytes = sdk.prove_number_mapping(&review)?;
    let file = staged_proof_file(output, &bytes)?;
    let mapping = sdk.verify_number_mapping(&review, &bytes)?;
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
    let review = read_review(review, review_sha256)?;
    let bytes = read_cache_file(proof, MAX_UCA_NUMBER_MAPPING_BYTES)?;
    let mapping = InstalledUcaAuthority::open(profile, profile_sha256)?
        .verify_number_mapping(&review, &bytes)?;
    Ok(mapping_report(&mapping, &bytes))
}

/// Submit either portable number object on the existing application lane.
pub fn prepare_transfer(
    bytes: Vec<u8>,
    lane_domain: [u8; 32],
    lane_max_bytes: usize,
    fragment_profile: FragmentProfile,
) -> Result<OutgoingMessage> {
    let bound = if bytes.starts_with(MAPPING_MAGIC) {
        mapping_parts(&bytes)?;
        MAX_UCA_NUMBER_MAPPING_BYTES
    } else {
        let (authority, _) = split(&bytes)?;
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
        let binding = Binding {
            chain: 781,
            genesis: &[3; 32],
            identity: "legacy.genesis",
            number: 100_000_000_007,
        };
        let keys = binding.declarations()?;
        let unexported = b"unrelated private account data";
        let changes = [
            StateChange::Put {
                key: keys[0].key.clone(),
                value: binding.number.to_be_bytes().to_vec(),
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
                number: binding.number + 1,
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
    fn public_mapping_and_private_authority_envelopes_have_distinct_consumers() -> Result<()> {
        let n = 100_000_000_001u64;
        let mut body = n.to_be_bytes().to_vec();
        body.extend_from_slice(b"binding");
        let mapping = frame(MAPPING_MAGIC, b"public header", &body)?;
        let full = encode(b"authority envelope", b"public mapping")?;
        let (header, decoded, wire) = mapping_parts(&mapping)?;
        assert_eq!(
            (header, decoded, wire),
            (b"public header".as_slice(), n, b"binding".as_slice())
        );
        assert!(split(&mapping).is_err());
        assert!(decode_proof(&mapping).is_err());
        assert!(mapping_parts(&full).is_err());
        assert!(mapping_parts(&mapping[..18]).is_err());
        assert!(unframe(&mapping, MAPPING_MAGIC, 1).is_err());
        Ok(())
    }
}
