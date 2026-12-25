//! Map the original authenticated private frontier to the native AOEM circuit.
//! The relying client constructs the review from its own certified header and claim.
use super::uca_authority::{UcaAuthorityClaimV1, UcaAuthorityStatementV1};
use crate::native_pipeline::{
    business::{uca_application::ApplicationGrantAccessV1, uca_identity::IdentityAccessV1},
    state::{
        frontier::OwnedStateInput,
        tree::{state_key_hash, Node, NodeHash, StateNodeReader},
    },
};
use anyhow::{ensure, Context, Result};
use novovm_adapter_api::unified_account::{UcaAccount, UcaKeyProofType};
use novovm_protocol::native_query::ApplicationGrantStateV1;
use novovm_protocol::uca_application::APPLICATION_GRANT_NO_EXPIRY;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

struct Projection {
    // Exact declaration order. The native capture has already checked complete
    // headers, canonical page lengths and every absent tail of both records.
    matches: Vec<Option<(NodeHash, Vec<u8>)>>,
    branches: Vec<Value>,
    boundary_values: Vec<(NodeHash, Vec<u8>)>,
}

impl Projection {
    fn from_frontier(input: &OwnedStateInput, keys: &[NodeHash]) -> Result<Self> {
        let lookup: BTreeMap<_, _> = keys
            .iter()
            .enumerate()
            .map(|(index, &key)| (key, index))
            .collect();
        ensure!(
            lookup.len() == keys.len(),
            "duplicate declared UCA tree key"
        );
        let mut out = Self {
            matches: vec![None; keys.len()],
            branches: Vec::new(),
            boundary_values: Vec::new(),
        };
        for entry in input.witness_nodes() {
            let (&hash, _, node) = entry?;
            match node {
                Node::Leaf { key, value } => {
                    if let Some(&index) = lookup.get(&key) {
                        ensure!(
                            out.matches[index].replace((hash, value)).is_none(),
                            "duplicate UCA leaf"
                        );
                    } else {
                        // The native circuit opens this private collision leaf for nonmembership.
                        out.boundary_values.push((key, value));
                    }
                }
                Node::Branch {
                    bit,
                    prefix,
                    left,
                    right,
                } => out.branches.push(json!({
                    "bit":bit,"prefix":prefix,"left":left,"right":right
                })),
            }
        }
        Ok(out)
    }

    fn pages(&self, keys: &[NodeHash], start: usize, end: usize) -> (Vec<Value>, Vec<u8>) {
        let mut pages = Vec::new();
        let mut record = Vec::new();
        // The first declared key is the length header. The offline path verifier
        // recomputes that leaf from the canonical circuit record length.
        for (key, leaf) in keys[start + 1..end]
            .iter()
            .zip(&self.matches[start + 1..end])
        {
            if let Some((hash, value)) = leaf {
                pages.push(json!({"key_hash":key,"leaf_hash":hash}));
                record.extend_from_slice(value);
            }
        }
        (pages, record)
    }
}

fn width(n: u64) -> Result<usize> {
    Ok(postcard::to_allocvec(&n)?.len())
}

// Layout slots are stable receipt encodings, not account classes. Only
// NOVOVM selects the legal serialized key bindings for a given claim.
#[cfg(feature = "uca-record-layouts")]
fn binding_layouts(claim: &UcaAuthorityClaimV1) -> [Option<UcaKeyProofType>; 3] {
    use UcaKeyProofType::*;
    match claim {
        UcaAuthorityClaimV1::Registration(_) => [None, Some(NativeRegistrationV1), None],
        UcaAuthorityClaimV1::DeviceGrant { .. } => [
            Some(GenesisInitializationV1),
            Some(NativeRegistrationV1),
            Some(NativeFirstEnrollmentV1),
        ],
    }
}

impl UcaAuthorityStatementV1 {
    pub fn normalized_review(&self) -> Result<Value> {
        let (chain, genesis) = self.claim.domain();
        let (identity, claim) = match &self.claim {
            UcaAuthorityClaimV1::Registration(intent) => {
                let digest: NodeHash = Sha256::digest(intent.signing_bytes()?).into();
                ensure!(
                    self.height >= intent.valid_from_height,
                    "UCA registration precedes its validity window"
                );
                (
                    intent.identity.as_str(),
                    json!({"Registration":{
                        "primary_key_ref":intent.primary_key_ref,
                        "intent_digest":digest,
                        "valid_from_height":intent.valid_from_height
                    }}),
                )
            }
            UcaAuthorityClaimV1::DeviceGrant { selector, revision } => {
                ensure!(
                    *revision > 0 && *revision < u64::MAX,
                    "UCA live grant revision"
                );
                (
                    selector.identity.as_str(),
                    json!({"DeviceGrant":{
                        "grant_id":selector.grant_id()?,"device":selector.device,"revision":revision
                    }}),
                )
            }
        };
        #[cfg(not(feature = "uca-record-layouts"))]
        {
            Ok(
                json!({"chain":chain,"genesis":genesis,"journal":self.journal()?,
            "state_root":self.state_root,"height":self.height,"identity":identity.as_bytes(),"claim":claim}),
            )
        }
        #[cfg(feature = "uca-record-layouts")]
        {
            let mut layouts = Vec::new();
            for binding in binding_layouts(&self.claim) {
                layouts.push(match binding {
                    None => None,
                    Some(kind) => {
                        let bytes = postcard::to_allocvec(&kind)?;
                        ensure!(bytes.len() == 1, "unsupported binding encoding");
                        Some((bytes[0], kind != UcaKeyProofType::GenesisInitializationV1))
                    }
                });
            }
            Ok(
                json!({"binding_layouts":layouts,"chain":chain,"genesis":genesis,"journal":self.journal()?,
            "state_root":self.state_root,"height":self.height,"identity":identity.as_bytes(),"claim":claim}),
            )
        }
    }

    pub fn capture_native_input(&self, source: &dyn StateNodeReader) -> Result<Value> {
        self.normalized_review()?;
        let (input, declarations) = self.checked_authority_frontier(source)?;
        let keys = declarations
            .iter()
            .map(|d| state_key_hash(&d.key))
            .collect::<Result<Vec<_>>>()?;
        let (chain, genesis) = self.claim.domain();
        let (identity, grant_window, grant_widths) = match &self.claim {
            UcaAuthorityClaimV1::Registration(intent) => (intent.identity.as_str(), None, None),
            UcaAuthorityClaimV1::DeviceGrant { selector, revision } => {
                let state = ApplicationGrantAccessV1::new(selector.clone())?
                    .read_under_rules(&input, self.state_root, self.height, true)?
                    .query_state(self.height)?;
                let ApplicationGrantStateV1::Present(view) = state else {
                    anyhow::bail!("UCA grant missing")
                };
                let expires = if view.expires_at_height == APPLICATION_GRANT_NO_EXPIRY {
                    0
                } else {
                    width(view.expires_at_height)?
                };
                (
                    selector.identity.as_str(),
                    Some([view.not_before_height, view.expires_at_height]),
                    Some(
                        json!({"revision":width(*revision)?,"not_before":width(view.not_before_height)?,"expires":expires}),
                    ),
                )
            }
        };
        let identity_count = IdentityAccessV1::new(chain, &genesis, identity)?
            .declarations()
            .len();
        ensure!(
            identity_count <= keys.len(),
            "UCA identity declaration count"
        );
        let projected = Projection::from_frontier(&input, &keys)?;
        let (identity_pages, bytes) = projected.pages(&keys, 0, identity_count);
        let account: UcaAccount = postcard::from_bytes(&bytes)?;
        let binding = account
            .primary_key_binding
            .context("UCA primary key witness missing")?;
        #[cfg(feature = "uca-record-layouts")]
        let layout = binding_layouts(&self.claim)
            .iter()
            .position(|kind| kind.as_ref() == Some(&binding.proof_type))
            .context("binding not allowed for authority claim")?;
        let grant_page = if grant_window.is_some() {
            let (mut pages, _) = projected.pages(&keys, identity_count, keys.len());
            ensure!(pages.len() == 1, "UCA grant data page count");
            pages.pop()
        } else {
            None
        };
        #[cfg(feature = "uca-record-layouts")]
        let binding_field = ("binding_layout", json!(layout));
        #[cfg(not(feature = "uca-record-layouts"))]
        let binding_field = (
            "native_binding",
            json!(binding.proof_type == UcaKeyProofType::NativeRegistrationV1),
        );
        Ok(json!({
            "shape":{"identity_len":identity.len(),(binding_field.0):binding_field.1,
                "verified_at":width(binding.verified_at)?,"created_at":width(account.created_at)?,"updated_at":width(account.updated_at)?,"grant":grant_widths},
            "identity_pages":identity_pages,"grant_page":grant_page,
            "witness":{"public_key":binding.public_key,"proof_payload":binding.proof_payload,"verified_at":binding.verified_at,
                "created_at":account.created_at,"updated_at":account.updated_at,"grant_window":grant_window},
            "branches":projected.branches,"boundary_values":projected.boundary_values
        }))
    }
}
