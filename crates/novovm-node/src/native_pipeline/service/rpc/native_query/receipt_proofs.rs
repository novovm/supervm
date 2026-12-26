mod origin_lookup;
use super::*;
use crate::native_pipeline::consensus::statement::{finalized_header, ReceiptFinalityProof};
use crate::native_pipeline::consensus::transport;
use novovm_protocol::native_query::{
    ArchiveChunk, ArchiveSelector, ARCHIVE_CHUNK_BYTES, MAX_ARCHIVE_PROOF_BYTES,
};
use sha2::{Digest, Sha256};

/// One short-lived response buffer and one read, shared by the existing query
/// owner. The buffer is derived from the original archive and carries no head
/// or consensus authority. An admitted read drains even if its client leaves.
#[derive(Default)]
pub(in super::super) struct ArchiveQueries {
    reading: Option<(u64, ProofKind, ArchiveRead)>,
    completed: Option<Completed>,
    auto: origin_lookup::Locators,
}

struct Completed {
    height: u64,
    kind: ProofKind,
    expires: Instant,
    proof: Option<EncodedProof>,
    material: Option<novovm_protocol::native_query::UcaOriginMaterialV1>,
}

struct EncodedProof {
    digest: Hash,
    bytes: Vec<u8>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum ProofKind {
    AssetReceipt,
    FinalizedHeader,
    FinalizedBody,
    ScopedFinalizedBody(Hash),
    QualificationNuap,
    QualificationNuapOrder,
    OriginMaterial,
}

impl ArchiveQueries {
    pub(super) fn poll(&mut self, node: &ResidentNode, now: Instant) {
        if self
            .completed
            .as_ref()
            .is_some_and(|done| done.expires <= now)
        {
            self.completed = None;
        }
        let Some((height, kind, read)) = &mut self.reading else {
            self.auto.poll(node, now);
            return;
        };
        let block = match read.poll(&node.pipeline) {
            Ok(None) => return,
            Ok(Some(block)) => block,
            Err(_) => None,
        };
        let material = if *kind == ProofKind::OriginMaterial {
            block
                .as_ref()
                .and_then(|block| original_registration_material(block).ok())
        } else {
            None
        };
        let proof = block.and_then(|block| {
            if matches!(kind, ProofKind::ScopedFinalizedBody(hash) if *hash != block.point().block_hash)
            {
                return None;
            }
            let mut order = Vec::new();
            if matches!(*kind, ProofKind::QualificationNuap | ProofKind::QualificationNuapOrder) {
                use crate::native_pipeline::business::uca_application::{
                    application_program_id_v1, application_receipt_codec_v1,
                    APPLICATION_SEMANTIC_VERSION_V1,
                };
                let context = block.stored().context();
                if novovm_protocol::nov_network::ISOLATED_V4 {
                    use crate::native_pipeline::business::uca_registration;
                    use novovm_protocol::{nov_network as net, uca_application::SignedApplicationGrantV1};
                    // V14 also executes other business under this profile. Disclose
                    // only a complete block of canonical grants for the pinned domain.
                    let rows = block.stored().raw_transactions();
                    if !cfg!(feature = "consensus-qualification")
                        || context.chain_id != net::CHAIN_ID
                        || context.genesis_config_commitment != net::GENESIS
                        || context.semantic_version != uca_registration::PHONE_RECOVERY_SEMANTIC_VERSION
                        || !uca_registration::supports_phone_recovery(context)
                        || block.stored().spend_outputs().is_some()
                        || rows.is_empty()
                    {
                        return None;
                    }
                    for raw in rows {
                        let tx = SignedApplicationGrantV1::decode(raw).ok()?;
                        if tx.intent.selector.chain_id != net::CHAIN_ID
                            || tx.intent.selector.genesis != net::GENESIS
                        {
                            return None;
                        }
                        if *kind == ProofKind::QualificationNuapOrder {
                            order.push(tx.intent.command_id().ok()?);
                        }
                    }
                } else if *kind == ProofKind::QualificationNuapOrder || context.business_program != application_program_id_v1()
                    || context.receipt_codec != application_receipt_codec_v1()
                    || context.semantic_version != APPLICATION_SEMANTIC_VERSION_V1
                {
                    return None;
                }
            }
            let bytes = match kind {
                ProofKind::AssetReceipt => {
                    ReceiptFinalityProof::from_archive(&block).and_then(|proof| proof.encode())
                }
                ProofKind::FinalizedHeader => finalized_header::encode(&block),
                ProofKind::FinalizedBody | ProofKind::ScopedFinalizedBody(_) | ProofKind::QualificationNuap => {
                    let limits = super::super::super::native_decode_limits(1, true);
                    transport::stored_body(block.stored(), limits)
                        .and_then(|body| transport::encode(&body, limits))
                }
                ProofKind::QualificationNuapOrder => {
                    let limits = super::super::super::native_decode_limits(1, true);
                    let stored = block.stored();
                    let body_id = transport::body_id(stored.context(), stored.raw_transactions(), limits).ok()?;
                    transport::encode(&transport::Message::ApplicationBodyReference {
                        context: *stored.context(), body_id, transactions: order,
                    }, limits)
                }
                ProofKind::OriginMaterial => return None,
            }
            .ok()?;
            if bytes.len() > MAX_ARCHIVE_PROOF_BYTES {
                return None;
            }
            Some(EncodedProof {
                digest: Sha256::digest(&bytes).into(),
                bytes,
            })
        });
        self.completed = Some(Completed {
            height: *height,
            kind: *kind,
            expires: now + Duration::from_secs(30),
            proof,
            material,
        });
        self.reading = None;
    }

    pub(super) fn answer(
        &mut self,
        node: &ResidentNode,
        request: ArchiveSelector,
        kind: ProofKind,
    ) -> Answer {
        let unavailable = Answer::Error(QueryError::Unavailable);
        if (kind == ProofKind::AssetReceipt && !node.public_asset_receipt_proofs)
            || (kind == ProofKind::FinalizedBody && !node.public_finalized_bodies)
        {
            return unavailable;
        }
        if let Some(done) = self
            .completed
            .as_ref()
            .filter(|done| done.height == request.height && done.kind == kind)
        {
            let Some(proof) = &done.proof else {
                return unavailable;
            };
            let start = request.offset as usize;
            if start >= proof.bytes.len() || (start != 0 && request.digest != proof.digest) {
                return unavailable;
            }
            let limit = (start + ARCHIVE_CHUNK_BYTES).min(proof.bytes.len());
            let chunk = ArchiveChunk {
                digest: proof.digest,
                total_bytes: proof.bytes.len() as u32,
                data: proof.bytes[start..limit].to_vec(),
            };
            return match kind {
                ProofKind::AssetReceipt => Answer::ReceiptProof(chunk),
                ProofKind::FinalizedHeader => Answer::FinalizedHeader(chunk),
                ProofKind::FinalizedBody
                | ProofKind::ScopedFinalizedBody(_)
                | ProofKind::QualificationNuap => Answer::FinalizedBody(chunk),
                ProofKind::QualificationNuapOrder => Answer::FinalizedApplicationReference(chunk),
                ProofKind::OriginMaterial => return unavailable,
            };
        }
        if request.offset != 0 {
            return unavailable;
        }
        self.start(node, request.height, kind)
    }

    pub(super) fn origin(
        &mut self,
        node: &ResidentNode,
        identity: &novovm_protocol::native_query::UcaIdentityIdV1,
        height: u64,
    ) -> Answer {
        use novovm_protocol::{
            native_query::UcaOriginMaterialV1 as Material, uca_number::UcaOriginV1,
        };
        if height == 0 {
            let Some(trust) = &node.pipeline.origin_trust else {
                return Answer::Error(QueryError::Unavailable);
            };
            let value = trust
                .genesis_identities
                .binary_search_by(|(name, _)| name.as_str().cmp(identity.as_str()))
                .ok()
                .and_then(|rank| {
                    Some(Material::Genesis {
                        origin: UcaOriginV1 {
                            height: 0,
                            index: rank.try_into().ok()?,
                        },
                        primary_key_digest: trust.genesis_identities[rank].1,
                    })
                })
                .unwrap_or(Material::Missing);
            return Answer::UcaOriginMaterial(value);
        }
        if let Some(done) = self
            .completed
            .as_ref()
            .filter(|done| done.kind == ProofKind::OriginMaterial && done.height == height)
        {
            return match &done.material {
                None => Answer::Error(QueryError::Unavailable),
                Some(value @ Material::Registration { intent, .. })
                    if &intent.identity == identity =>
                {
                    Answer::UcaOriginMaterial(value.clone())
                }
                Some(_) => Answer::UcaOriginMaterial(Material::Missing),
            };
        }
        match self.start(node, height, ProofKind::OriginMaterial) {
            Answer::Error(QueryError::Busy) => Answer::UcaOriginMaterial(Material::Pending),
            other => other,
        }
    }

    pub(super) fn origin_auto(
        &mut self,
        node: &ResidentNode,
        identity: &novovm_protocol::native_query::UcaIdentityIdV1,
        now: Instant,
    ) -> Answer {
        use novovm_protocol::native_query::UcaOriginMaterialV1 as Material;
        match self.origin(node, identity, 0) {
            Answer::UcaOriginMaterial(Material::Missing) => (),
            answer => return answer,
        }
        if self.reading.is_some() {
            return Answer::UcaOriginMaterial(Material::Pending);
        }
        self.auto.answer(node, identity, now)
    }

    fn start(&mut self, node: &ResidentNode, height: u64, kind: ProofKind) -> Answer {
        let unavailable = Answer::Error(QueryError::Unavailable);
        let busy = Answer::Error(QueryError::Busy);
        if self.reading.is_some() || self.auto.running() {
            return busy;
        }
        let core = &node.controller;
        let Some(head) = core.head().filter(|head| height <= head.height) else {
            return unavailable;
        };
        let Ok(read) = ArchiveRead::new(height, head, core.context(), node.validators.clone())
        else {
            return unavailable;
        };
        self.completed = None;
        self.reading = Some((height, kind, read));
        busy
    }
}

// Only the original Register command may identify an account birth. No signature
// or unrelated row is exposed. The client independently verifies the receipt/QC.
fn original_registration_material(
    block: &crate::native_pipeline::consensus::ArchiveBlock,
) -> Result<novovm_protocol::native_query::UcaOriginMaterialV1> {
    use crate::native_pipeline::business::uca_registration as business;
    use novovm_protocol::{
        native_query::UcaOriginMaterialV1 as Material, uca_number::UcaOriginV1,
        uca_registration::SignedUcaRegistrationV1,
    };
    let stored = block.stored();
    let [row] = stored.raw_transactions() else {
        return Ok(Material::Missing);
    };
    if !row.starts_with(b"NUIR\x01\x41") {
        return Ok(Material::Missing);
    }
    let signed = SignedUcaRegistrationV1::decode(row)?;
    let context = stored.context();
    if !business::is_profile(context) {
        return Ok(Material::Missing);
    }
    let [receipt] = stored.receipt_bytes() else {
        return Ok(Material::Missing);
    };
    let digest = Sha256::digest(signed.intent.signing_bytes()?).into();
    let original_number = match context.semantic_version {
        business::REGISTRATION_SEMANTIC_VERSION | business::DEVICE_REPLACEMENT_SEMANTIC_VERSION
            if *receipt == business::receipt(digest) =>
        {
            None
        }
        business::NUMBERED_REGISTRATION_SEMANTIC_VERSION if receipt.len() == 45 => {
            let number = u64::from_be_bytes(receipt[37..].try_into()?);
            ensure!(
                *receipt == business::numbered_receipt(digest, number),
                "original registration receipt differs"
            );
            Some(number)
        }
        _ => return Ok(Material::Missing),
    };
    Ok(Material::Registration {
        origin: UcaOriginV1 {
            height: context.height,
            index: 0,
        },
        intent: signed.intent,
        original_number,
    })
}
