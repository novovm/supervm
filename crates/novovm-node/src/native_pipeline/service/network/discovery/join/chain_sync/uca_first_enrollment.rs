//! One portable finality and state witness for the original bound UCA enrollment.
use super::*;
use crate::native_pipeline::{
    business::{
        uca_application::ApplicationGrantAccessV1,
        uca_identity::IdentityAccessV1,
        uca_number::{identity_origin_key, origin_identity_key},
    },
    state::{
        frontier::{CaptureBudget, DeclaredAccess, OwnedStateInput},
        tree::{read_state_value, StateNodeReader},
    },
};
use novovm_exec::uca_enrollment::VerifiedUcaFirstEnrollmentV1;
use novovm_protocol::{
    uca_application::ApplicationGrantSelectorV1, uca_enrollment::SignedUcaFirstEnrollmentV1,
    uca_number::UcaOriginV1,
};

const MAGIC: &[u8; 8] = b"NVUCAE01";
const PREFIX_BYTES: usize = MAGIC.len() + 4 + 12;
const BUDGET: CaptureBudget = CaptureBudget {
    keys: 37,
    nodes: 37 * 257,
    bytes: 1024 * 1024,
};
const MAX_WITNESS_WIRE_BYTES: usize = BUDGET.bytes + BUDGET.nodes * 34 + BUDGET.keys * 259 + 48;

/// An independently verified historical enrollment, with its permanent number.
/// The initial device grant is verified at this root; current authority still
/// follows the finalized revocation and replacement rules.
#[derive(Debug, Clone, Serialize)]
pub struct VerifiedFirstEnrollment {
    pub request_hash: [u8; 32],
    pub origin: UcaOriginV1,
    pub number: String,
    pub block_hash: [u8; 32],
    pub state_root: [u8; 32],
    pub device_scope: ApplicationGrantSelectorV1,
}

impl InstalledUcaAuthority {
    pub fn supports_first_enrollment_at_latest_finalized(&self) -> Result<bool> {
        let height = self.latest_cached_height()?;
        let header = self.local_header(height)?;
        let policy = EvidencePolicy::Current(None);
        let accepted = self.certified_head(self.domain, height, policy, &header)?;
        self.confirm_fresh_head(accepted, policy, &header)?;
        Ok(accepted.first_enrollment)
    }

    /// Resolve a previously submitted request using the independently verified
    /// state cache. The caller owns synchronization via the existing connection.
    pub fn first_enrollment_origin(&self, raw: &[u8]) -> Result<Option<UcaOriginV1>> {
        let signed = SignedUcaFirstEnrollmentV1::decode(raw)?;
        let intent = &signed.intent.registration;
        let history = cached_header_paths(&self.cache)?;
        let (&height, path) = history
            .last_key_value()
            .context("no synchronized finalized header")?;
        let height = NonZeroU64::new(height).context("invalid synchronized height")?;
        let header = read_cache_file(path, finalized_header::MAX_BYTES)?;
        let latest = self.certified_head(
            (intent.chain_id, intent.genesis),
            height,
            EvidencePolicy::Current(None),
            &header,
        )?;
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let identity =
            IdentityAccessV1::new(intent.chain_id, &intent.genesis, intent.identity.as_str())?;
        let input = OwnedStateInput::capture(
            &nodes,
            latest.point.state_root,
            identity.declarations(),
            BUDGET,
        )?;
        if identity
            .read(&input, latest.point.state_root, height.get())?
            .is_none()
        {
            return Ok(None);
        }
        identity.verify_first_enrollment_binding(
            &input,
            &signed.root_public_key,
            Sha256::digest(raw).into(),
        )?;
        let origin = read_origin(&nodes, latest.point.state_root, &signed.intent.device_scope)?;
        ensure!(
            origin.height <= height.get(),
            "first enrollment origin follows its certified state"
        );
        Ok(Some(origin))
    }

    pub fn prove_first_enrollment(&self, raw: &[u8], origin: UcaOriginV1) -> Result<Vec<u8>> {
        let height = NonZeroU64::new(origin.height)
            .context("first enrollment cannot be a genesis record")?;
        let header = self.local_header(height)?;
        let (accepted, signed) = self.checked_first_enrollment(raw, origin, &header)?;
        let nodes = SnapshotNodes::proof_source(self.cache.join("state-nodes"))?;
        let (grant, keys) = declarations(&signed.intent().device_scope, origin)?;
        let input = OwnedStateInput::capture(&nodes, accepted.point.state_root, &keys, BUDGET)?;
        check_binding(&input, &grant, &signed, origin, Sha256::digest(raw).into())?;
        let witness = input.encode_witness(BUDGET)?;
        let mut wire = Vec::with_capacity(PREFIX_BYTES + header.len() + witness.len());
        wire.extend_from_slice(MAGIC);
        wire.extend_from_slice(&u32::try_from(header.len())?.to_be_bytes());
        wire.extend_from_slice(&origin.to_bytes());
        wire.extend_from_slice(&header);
        wire.extend_from_slice(&witness);
        Ok(wire)
    }

    pub fn verify_first_enrollment(
        &self,
        raw: &[u8],
        wire: &[u8],
    ) -> Result<VerifiedFirstEnrollment> {
        ensure!(
            (PREFIX_BYTES..=PREFIX_BYTES + finalized_header::MAX_BYTES + MAX_WITNESS_WIRE_BYTES)
                .contains(&wire.len())
                && wire.starts_with(MAGIC),
            "invalid finalized first enrollment proof envelope"
        );
        let length = u32::from_be_bytes(wire[8..12].try_into()?) as usize;
        ensure!(
            (1..=finalized_header::MAX_BYTES).contains(&length)
                && length < wire.len() - PREFIX_BYTES,
            "invalid first enrollment header length"
        );
        let origin = UcaOriginV1::from_bytes(&wire[12..PREFIX_BYTES])?;
        let (header, witness) = wire[PREFIX_BYTES..].split_at(length);
        let (accepted, signed) = self.checked_first_enrollment(raw, origin, header)?;
        let (grant, keys) = declarations(&signed.intent().device_scope, origin)?;
        let input =
            OwnedStateInput::from_witness(accepted.point.state_root, &keys, witness, BUDGET)?;
        let request_hash = Sha256::digest(raw).into();
        check_binding(&input, &grant, &signed, origin, request_hash)?;
        self.confirm_fresh_head(accepted, EvidencePolicy::Historical, header)?;
        Ok(VerifiedFirstEnrollment {
            request_hash,
            origin,
            number: origin.to_string(),
            block_hash: accepted.point.block_hash,
            state_root: accepted.point.state_root,
            device_scope: signed.intent().device_scope.clone(),
        })
    }

    fn checked_first_enrollment(
        &self,
        raw: &[u8],
        origin: UcaOriginV1,
        header: &[u8],
    ) -> Result<(AcceptedHead, VerifiedUcaFirstEnrollmentV1)> {
        let signed = SignedUcaFirstEnrollmentV1::decode(raw)?;
        let chain = signed.intent.registration.chain_id;
        let genesis = signed.intent.registration.genesis;
        let height = NonZeroU64::new(origin.height)
            .context("first enrollment requires a post-genesis block")?;
        let accepted =
            self.certified_head((chain, genesis), height, EvidencePolicy::Historical, header)?;
        ensure!(
            accepted.first_enrollment && u64::from(origin.index) < accepted.transaction_count,
            "certified block does not admit the first enrollment position"
        );
        let signed = self
            .facade
            .verify_first_enrollment(signed, chain, genesis, height.get())?;
        Ok((accepted, signed))
    }
}

fn read_origin(
    nodes: &dyn StateNodeReader,
    root: [u8; 32],
    scope: &ApplicationGrantSelectorV1,
) -> Result<UcaOriginV1> {
    let key = identity_origin_key(scope.chain_id, &scope.genesis, scope.identity.as_str())?;
    let value = read_state_value(nodes, root, &key)?.context("certified UCA origin is missing")?;
    Ok(UcaOriginV1::from_bytes(&value)?)
}

fn declarations(
    scope: &ApplicationGrantSelectorV1,
    origin: UcaOriginV1,
) -> Result<(ApplicationGrantAccessV1, Vec<DeclaredAccess>)> {
    let grant = ApplicationGrantAccessV1::new(scope.clone())?;
    let mut keys = grant.declarations().to_vec();
    for key in [
        identity_origin_key(scope.chain_id, &scope.genesis, scope.identity.as_str())?,
        origin_identity_key(scope.chain_id, &scope.genesis, origin)?,
    ] {
        keys.push(DeclaredAccess {
            key,
            may_put: false,
            may_delete: false,
        });
    }
    Ok((grant, keys))
}

fn check_binding(
    input: &OwnedStateInput,
    grant: &ApplicationGrantAccessV1,
    signed: &VerifiedUcaFirstEnrollmentV1,
    origin: UcaOriginV1,
    request_hash: [u8; 32],
) -> Result<()> {
    let intent = &signed.intent().registration;
    let id = intent.identity.as_str();
    let identity = IdentityAccessV1::new(intent.chain_id, &intent.genesis, id)?;
    identity.verify_first_enrollment_binding(input, signed.root_public_key(), request_hash)?;
    grant.verify_first_enrollment_grant(input, signed)?;
    ensure!(
        input
            .read(&identity_origin_key(intent.chain_id, &intent.genesis, id)?)?
            .as_deref()
            == Some(origin.to_bytes().as_slice())
            && input
                .read(&origin_identity_key(
                    intent.chain_id,
                    &intent.genesis,
                    origin
                )?)?
                .as_deref()
                == Some(id.as_bytes()),
        "certified permanent UCA number differs from the enrolled identity"
    );
    Ok(())
}
