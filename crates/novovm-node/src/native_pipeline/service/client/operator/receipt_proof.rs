use super::*;
use crate::native_pipeline::consensus::{
    statement::{finalized_header, ParentPoint, ReceiptFinalityProof, VerifiedReceiptFinality},
    wire::Context as ConsensusContext,
};
use novovm_consensus::round_bft::crypto::{ConsensusVerifier, MLDSA65_CONTEXT};
use novovm_network::product_overlay::TransportVerifier;
use novovm_protocol::native_query::{
    ArchiveChunk, ArchiveSelector, ObjectSelector, QueryError, MAX_ARCHIVE_PROOF_BYTES,
};
use sha2::{Digest, Sha256};

struct ProofVerifier<V>(V);

impl<V: TransportVerifier> ConsensusVerifier for ProofVerifier<V> {
    fn verify_mldsa65(&self, public: &[u8], message: &[u8], signature: &[u8]) -> Result<()> {
        self.0.verify(public, message, MLDSA65_CONTEXT, signature)
    }
}

/// Fetch the next block's evidence using a separately verified local parent.
pub fn verified_receipt(config_path: &Path, parent_path: &Path, hash: &str) -> Result<Value> {
    let transaction = transaction_hash(hash)?;
    let parent = serde_json::from_slice(&read_bounded(parent_path, 4096)?)?;
    let config_path = config_path.canonicalize()?;
    let config = read_client_config(&config_path)?;
    let (identity, domain) = config.identity(config_path.parent().context("config directory")?)?;
    let target = ProofTarget::new(&domain, identity.clone(), parent, transaction)?;
    let mut client = config.connect(identity, domain)?;
    let deadline = Instant::now() + Duration::from_millis(config.timeout_ms);
    let mut download = Download::new(target.height());
    loop {
        let answer = authority::query_reply(&mut client, download.selector()?, deadline)?;
        let busy = matches!(answer, Answer::Error(QueryError::Busy));
        if let Some(bytes) = download.accept(answer)? {
            return target.verify(&bytes);
        }
        if busy {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Export the native certificate bytes. The activation reviewer verifies them
/// against its own pinned preceding checkpoint before deriving a subject.
pub fn activation_anchor(config_path: &Path, height: u64, output: &Path) -> Result<Value> {
    use std::io::Write;
    ensure!(height > 0, "activation anchor must be finalized");
    let config_path = config_path.canonicalize()?;
    let config = read_client_config(&config_path)?;
    let (identity, domain) = config.identity(config_path.parent().context("config directory")?)?;
    let mut client = config.connect(identity, domain)?;
    let deadline = Instant::now() + Duration::from_millis(config.timeout_ms);
    let mut download = Download::header(height);
    loop {
        let answer = authority::query_reply(&mut client, download.selector()?, deadline)?;
        let busy = matches!(answer, Answer::Error(QueryError::Busy));
        if let Some(bytes) = download.accept(answer)? {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(output)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            return Ok(json!({
                "kind":"native_finalized_header_export",
                "height":height,
                "sha256":format!("{:x}", Sha256::digest(&bytes)),
                "independently_verified_finality":false,
            }));
        }
        if busy {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

pub(crate) fn transaction_hash(hash: &str) -> Result<[u8; 32]> {
    let transaction: [u8; 32] = crate::native_pipeline::service::config::decode_hex(hash)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("expected a 32-byte transaction hash"))?;
    ensure!(transaction != [0; 32], "missing transaction pin");
    Ok(transaction)
}

pub(crate) struct ProofTarget {
    context: ConsensusContext,
    parent: ParentPoint,
    verifier: Arc<FinalityVerifier>,
    transaction: [u8; 32],
}

impl ProofTarget {
    pub(crate) fn new(
        domain: &MessageDomain,
        identity: TransportIdentity,
        parent: ParentPoint,
        transaction: [u8; 32],
    ) -> Result<Self> {
        Self::with_verifier(
            Arc::new(FinalityVerifier::new(domain, identity)),
            parent,
            transaction,
        )
    }

    pub(crate) fn with_verifier(
        verifier: Arc<FinalityVerifier>,
        parent: ParentPoint,
        transaction: [u8; 32],
    ) -> Result<Self> {
        validate_parent(&parent)?;
        let context = verifier.context(&parent)?;
        Ok(Self {
            context,
            parent,
            verifier,
            transaction,
        })
    }

    pub(crate) fn height(&self) -> u64 {
        self.context.height
    }

    pub(crate) fn verify(&self, bytes: &[u8]) -> Result<Value> {
        self.report(&self.verify_finality(bytes)?, bytes.len())
    }

    pub(crate) fn verify_finality(&self, bytes: &[u8]) -> Result<VerifiedReceiptFinality> {
        let proof = ReceiptFinalityProof::decode(bytes)?;
        proof.verify(
            &self.verifier.set,
            self.context,
            &self.parent,
            self.transaction,
        )
    }

    pub(crate) fn report(
        &self,
        verified: &VerifiedReceiptFinality,
        proof_len: usize,
    ) -> Result<Value> {
        use crate::native_pipeline::service::rpc::hex;
        let receipt = verified.receipt();
        let block = verified.block();
        let decision = verified.decision();
        let signers = decision
            .certificate()
            .votes
            .iter()
            .map(|vote| {
                let member = self
                    .verifier
                    .set
                    .member(&vote.validator_id)
                    .context("verified precommit signer missing from validator set")?;
                Ok(json!({"validator_id": hex(&vote.validator_id), "weight": member.weight()}))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(json!({
            "independently_verified_finality": true,
            "tx_hash": hex(&receipt.tx_hash),
            "success": receipt.success,
            "nonce_after": receipt.nonce_after,
            "charged_fee": receipt.charged_fee,
            "height": block.height,
            "block_hash": hex(&block.block_hash),
            "state_root": hex(&block.state_root),
            "proof_bytes": proof_len,
            "precommit_certificate": {
                "round": decision.proposal().round,
                "signed_weight": decision.signed_weight(),
                "quorum_weight": self.verifier.set.quorum_weight(),
                "signers": signers,
            },
        }))
    }
}

pub(crate) fn validate_parent(parent: &ParentPoint) -> Result<()> {
    ensure!(
        parent.state_root != [0; 32]
            && parent.receipt_batch_commitment != [0; 32]
            && (parent.height == 0) == (parent.block_hash == [0; 32])
            && (parent.height == 0) == (parent.decision_hash == [0; 32]),
        "invalid separately verified parent checkpoint"
    );
    Ok(())
}

pub(crate) struct FinalityVerifier {
    domain: (u64, [u8; 32], [u8; 32]),
    set: ValidatorSet,
}

impl FinalityVerifier {
    pub(crate) fn new(domain: &MessageDomain, verifier: impl TransportVerifier + 'static) -> Self {
        Self {
            domain: (domain.chain_id, domain.genesis, domain.protocol),
            set: (*domain.validators)
                .clone()
                .with_verifier(Arc::new(ProofVerifier(verifier))),
        }
    }

    fn context(&self, parent: &ParentPoint) -> Result<ConsensusContext> {
        Ok(ConsensusContext {
            chain_id: self.domain.0,
            genesis_config_commitment: self.domain.1,
            protocol_commitment: self.domain.2,
            epoch: self.set.epoch(),
            validator_set_hash: self.set.hash(),
            height: parent
                .height
                .checked_add(1)
                .context("parent height exhausted")?,
            parent_block_hash: parent.block_hash,
            parent_decision_hash: parent.decision_hash,
        })
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn verify_business_activation(
        &self,
        config: &crate::native_pipeline::consensus::business_activation::BusinessActivationConfig,
        parent: &ParentPoint,
        previous: novovm_consensus::round_bft::wire::activation::BusinessRules,
    ) -> Result<()> {
        use novovm_consensus::round_bft::wire::activation::VerifiedBusinessActivation;
        let subject = config.activation;
        ensure!(
            subject.context == self.context(parent)?
                && subject.parent_state_root == parent.state_root
                && subject.parent_receipt_root == parent.receipt_batch_commitment
                && subject.parent_state_version == parent.state_version
                && subject.previous == previous,
            "business activation differs from the certified parent or its rules"
        );
        VerifiedBusinessActivation::verify(subject, &config.approvals, &self.set)?;
        Ok(())
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn verify_header(
        &self,
        bytes: &[u8],
        parent: &ParentPoint,
    ) -> Result<finalized_header::VerifiedHeader> {
        finalized_header::verify(bytes, &self.set, self.context(parent)?, parent)
    }

    #[cfg(all(feature = "iroh-transport", feature = "consensus-qualification"))]
    pub(super) fn verify_header_with_decision(
        &self,
        bytes: &[u8],
        parent: &ParentPoint,
    ) -> Result<(
        finalized_header::VerifiedHeader,
        novovm_consensus::round_bft::VerifiedDecision,
    )> {
        finalized_header::verify_with_decision(bytes, &self.set, self.context(parent)?, parent)
    }
}

enum DownloadTarget {
    Receipt(u64),
    Header(u64),
    Body(u64, usize),
    ApplicationReference(u64, usize),
    UcaOriginProof(usize),
}

pub(crate) struct Download {
    target: DownloadTarget,
    expected_total: Option<usize>,
    digest: [u8; 32],
    bytes: Vec<u8>,
}

impl Download {
    pub(crate) fn new(height: u64) -> Self {
        Self::with_target(DownloadTarget::Receipt(height), [0; 32])
    }

    pub(crate) fn header(height: u64) -> Self {
        Self::with_target(DownloadTarget::Header(height), [0; 32])
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn body(height: u64, max_bytes: usize) -> Self {
        Self::with_target(DownloadTarget::Body(height, max_bytes), [0; 32])
    }

    #[cfg(feature = "iroh-transport")]
    #[cfg(feature = "consensus-qualification")]
    pub(super) fn application_reference(height: u64, max_bytes: usize) -> Self {
        Self::with_target(
            DownloadTarget::ApplicationReference(height, max_bytes),
            [0; 32],
        )
    }

    #[cfg(feature = "iroh-transport")]
    pub(crate) fn offset(&self) -> usize {
        self.bytes.len()
    }

    pub(crate) fn uca_origin_proof(digest: [u8; 32], max_bytes: usize) -> Self {
        Self::with_target(DownloadTarget::UcaOriginProof(max_bytes), digest)
    }

    fn with_target(target: DownloadTarget, digest: [u8; 32]) -> Self {
        Self {
            target,
            expected_total: None,
            digest,
            bytes: Vec::new(),
        }
    }

    pub(crate) fn selector(&self) -> Result<Query> {
        let offset = u32::try_from(self.bytes.len())?;
        let digest = self.digest;
        Ok(match self.target {
            DownloadTarget::Receipt(height) => Query::ReceiptProof(ArchiveSelector {
                height,
                offset,
                digest,
            }),
            DownloadTarget::Header(height) => Query::FinalizedHeader(ArchiveSelector {
                height,
                offset,
                digest,
            }),
            DownloadTarget::ApplicationReference(height, _) => {
                Query::FinalizedApplicationReference(ArchiveSelector {
                    height,
                    offset,
                    digest,
                })
            }
            DownloadTarget::Body(height, _) => Query::FinalizedBody(ArchiveSelector {
                height,
                offset,
                digest,
            }),
            DownloadTarget::UcaOriginProof(_) => {
                Query::UcaOriginProof(ObjectSelector { offset, digest })
            }
        })
    }

    pub(crate) fn accept(&mut self, answer: Answer) -> Result<Option<Vec<u8>>> {
        let ArchiveChunk {
            total_bytes,
            digest,
            data,
        } = match (&self.target, answer) {
            (DownloadTarget::Receipt(_), Answer::ReceiptProof(chunk))
            | (DownloadTarget::Header(_), Answer::FinalizedHeader(chunk))
            | (
                DownloadTarget::ApplicationReference(_, _),
                Answer::FinalizedApplicationReference(chunk),
            )
            | (DownloadTarget::Body(_, _), Answer::FinalizedBody(chunk))
            | (DownloadTarget::UcaOriginProof(_), Answer::UcaOriginProof(chunk)) => chunk,
            (target, Answer::Error(QueryError::Busy))
                if self.bytes.is_empty() || matches!(target, DownloadTarget::UcaOriginProof(_)) =>
            {
                return Ok(None);
            }
            _ => anyhow::bail!("requested archive proof unavailable"),
        };
        let total = total_bytes as usize;
        let limit = match self.target {
            DownloadTarget::Receipt(_) => MAX_ARCHIVE_PROOF_BYTES,
            DownloadTarget::Header(_) => finalized_header::MAX_BYTES,
            DownloadTarget::Body(_, limit) | DownloadTarget::ApplicationReference(_, limit) => {
                limit.min(MAX_ARCHIVE_PROOF_BYTES)
            }
            DownloadTarget::UcaOriginProof(limit) => limit.min(MAX_ARCHIVE_PROOF_BYTES),
        };
        if matches!(self.target, DownloadTarget::UcaOriginProof(_)) {
            ensure!(
                digest == self.digest,
                "UCA proof differs from the requested content digest"
            );
        }
        ensure!(
            total <= limit
                && !data.is_empty()
                && data.len() <= total.saturating_sub(self.bytes.len()),
            "archive proof byte limit"
        );
        if let Some(expected) = self.expected_total {
            ensure!(
                expected == total && digest == self.digest,
                "archive proof changed during download"
            );
        } else {
            self.expected_total = Some(total);
            self.digest = digest;
        }
        self.bytes.extend_from_slice(&data);
        if self.bytes.len() == total {
            let observed_digest: [u8; 32] = Sha256::digest(&self.bytes).into();
            ensure!(
                observed_digest == self.digest,
                "archive proof digest differs from response"
            );
            return Ok(Some(std::mem::take(&mut self.bytes)));
        }
        Ok(None)
    }
}
