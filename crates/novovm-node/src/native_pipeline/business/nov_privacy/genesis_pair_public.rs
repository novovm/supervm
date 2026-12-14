//! Public, non-issuing verification of the isolated H0 pair. No wallet dependency.
//! A successful result does not establish HPKE correctness or authorize a state write.
use super::*;
use novovm_protocol::{
    native_economics::INITIAL_SUPPLY_ATOMS,
    private_nov::{recovery_digest, PrivateNovOutputV1},
};

/// Domain, founder controller and ordered (claim digest, epoch) pins must come
/// from an independently authenticated approval, never from the untrusted frame.
/// Returns only a reconstructed root. No state handle or approval token escapes.
pub fn verify_binding(
    verifier: &aoem_bindings::genesis_pair::Qualification,
    domain: &Domain,
    controller: &AssetAccountAuthorityV2,
    approval: NodeHash,
    grants: [(NodeHash, u64); 2],
    public: &[u8; 603],
    proof: &[u8; 27968],
) -> Result<NodeHash> {
    Ok(verified_update(
        verifier, domain, controller, approval, grants, public, proof,
    )?
    .root())
}

pub(crate) fn verified_update(
    verifier: &aoem_bindings::genesis_pair::Qualification,
    domain: &Domain,
    controller: &AssetAccountAuthorityV2,
    approval: NodeHash,
    grants: [(NodeHash, u64); 2],
    public: &[u8; 603],
    proof: &[u8; 27968],
) -> Result<crate::native_pipeline::state::tree::StagedStateUpdate> {
    ensure!(
        public[..8] == domain.chain.to_be_bytes()
            && public[8..40] == domain.signing_domain
            && public[40] == NATIVE_NOV_ASSET
            && public[41..57] == INITIAL_SUPPLY_ATOMS.to_be_bytes()
            && grants[0].0 != grants[1].0
            && grants[0].1 == controller.current_spend_epoch,
        "H0 header or approval mismatch"
    );
    let slot = |index: usize, owner: NodeHash| -> Result<IssueOutput> {
        let base = 121 + index * 241;
        let row = &public[base..base + 241];
        let (digest, epoch) = grants[index];
        ensure!(
            digest != [0; 32]
                && epoch > 0
                && row[..32] == owner
                && row[32..64] == digest
                && row[233..] == epoch.to_be_bytes(),
            "unapproved H0 receiver"
        );
        let ciphertext = &row[96..233];
        Ok(IssueOutput {
            output: PrivateNovOutputV1 {
                note_commitment: row[64..96].try_into()?,
                recovery_ciphertext_digest: recovery_digest(ciphertext),
            },
            recovery_ciphertext: ciphertext.to_vec(),
        })
    };
    let pair = [
        slot(0, domain.founder_binding)?,
        slot(1, domain.treasury_binding)?,
    ];
    check_pair(&pair)?;
    let outputs = pair.each_ref().map(|item| item.output);
    let mut nodes = Nodes(BTreeMap::new());
    let (preview, update) = domain.plan_with_binding(
        &nodes,
        empty_root(),
        0,
        Issue::Genesis(pair),
        Some(controller),
        Some(EnrollmentRecords::genesis(approval)),
    )?;
    ensure!(
        public[57..89] == preview.proposed_root && public[89..121] == preview.statement,
        "H0 root or statement mismatch"
    );
    nodes.0.extend(update.nodes().clone());
    verify_initial_root(domain, controller, approval, &preview, &nodes, &outputs)?;
    ensure!(verifier.verify(public, proof)?, "H0 binding proof rejected");
    Ok(update)
}
