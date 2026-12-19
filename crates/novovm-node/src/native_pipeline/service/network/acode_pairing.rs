//! Acode login-before-UCA over NVUCAWR1. The broker never submits grants or
//! opens mailbox capabilities. It retains an approval for one authenticated
//! desktop retrieval, bounded to this node instance and a short lifetime.
use super::*;
use novovm_adapter_api::{uca_key_binding::derive_primary_key_ref_from_binding_v1, UcaKeyAlgo};
use novovm_network::product_overlay::TransportVerifier;
use novovm_protocol::{
    native_query::{
        Answer, IdentityStateV1, IdentityStatusV1, Query, UcaOriginSelectorV1, UcaOriginStateV1,
    },
    uca_application::{ApplicationGrantActionV1, SignedApplicationGrantV1, APPLICATION_CONTEXT_V1},
    uca_number::{parse_identity_number, UcaOriginV1},
    uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
use rand::{rngs::OsRng, Rng, RngCore};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

type Hash = [u8; 32];
pub const ACODE_PAIRING_CONTEXT_V1: &[u8] = b"NOVOVM/ACODE/pairing-approval/v1";
const TTL: Duration = Duration::from_secs(120);
const GUESS_WINDOW: Duration = Duration::from_secs(10);
const MAX_FAILED_CODES: u16 = 16;
const MAX_PENDING: usize = 256; // bounded ephemeral records, not a transport worker limit
pub(super) const MAX_PAIRING_WIRE: usize = 12 * 1024;

pub struct AcodePairingRouteV1 {
    /// Zero-based index in the installed validator transport keys in sorted
    /// order. Unreachable validators retain their indices.
    pub slot: usize,
    pub record: PeerSignedRelayRecordV1,
}

pub struct AcodePairingRoutesV1 {
    pub pins: (u64, Hash, Hash),
    pub routes: Vec<AcodePairingRouteV1>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcodePairingChallengeV1 {
    pub id: Hash,
    pub desktop_public_key: Vec<u8>,
    pub nonce: Hash,
    pub valid_until_ms: u64,
}

#[derive(Serialize, Deserialize)]
pub enum AcodePairingRequestV1 {
    OpenQr {
        nonce: Hash,
    },
    OpenShort,
    ClaimShort {
        code: u32,
        nonce: Hash,
    },
    Review {
        id: Hash,
    },
    Approve {
        id: Hash,
        approval: AcodePairingApprovalV1,
    },
    Take {
        id: Hash,
    },
}

#[derive(Serialize, Deserialize)]
pub enum AcodePairingReplyV1 {
    Short { id: Hash, code: u32 },
    Challenge(AcodePairingChallengeV1),
    Pending,
    Approved(AcodePairingApprovalV1),
    Accepted,
    Unavailable,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AcodePairingApprovalV1 {
    pub number: String,
    pub signed_grant: Vec<u8>,
    pub session_signature: Vec<u8>,
}

fn digest(value: &[u8]) -> Hash {
    Sha256::digest(value).into()
}

fn wall_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn origin(number: &str) -> Result<UcaOriginV1> {
    Ok(parse_identity_number(number)?)
}

/// The caller obtains the number and grant from its verified owner, then signs
/// these bytes under ACODE_PAIRING_CONTEXT_V1 after explicit consent.
pub fn acode_pairing_signing_bytes_v1(
    pins: (u64, Hash, Hash),
    challenge: &AcodePairingChallengeV1,
    number: &str,
    signed_grant: &[u8],
) -> Result<Vec<u8>> {
    origin(number)?;
    let now = wall_ms()?;
    ensure!(
        challenge.valid_until_ms > now
            && challenge.valid_until_ms - now <= (TTL + Duration::from_secs(5)).as_millis() as u64,
        "pairing challenge expired or clock differs"
    );
    ensure!(
        challenge.id != [0; 32] && challenge.nonce != [0; 32],
        "invalid pairing challenge"
    );
    let grant = SignedApplicationGrantV1::decode(signed_grant)?;
    let selector = &grant.intent.selector;
    ensure!(
        (selector.chain_id, selector.genesis) == (pins.0, pins.1)
            && selector.is_novonet_self_device()
            && challenge.desktop_public_key.len() == MLDSA65_PUBLIC_KEY_BYTES
            && selector.device == digest(&challenge.desktop_public_key)
            && matches!(
                grant.intent.action,
                ApplicationGrantActionV1::Authorize { .. }
            ),
        "grant does not authorize this pairing"
    );
    Ok(postcard::to_allocvec(&(
        ACODE_PAIRING_CONTEXT_V1,
        pins,
        challenge,
        number,
        digest(signed_grant),
    ))?)
}

struct Entry {
    expires: Instant,
    valid_until_ms: u64,
    phone: Option<Hash>,
    code: Option<u32>,
    challenge: Option<AcodePairingChallengeV1>,
    approval: Option<AcodePairingApprovalV1>,
}

#[derive(Default)]
pub(super) struct Store {
    entries: BTreeMap<Hash, Entry>,
    failed_codes: Option<(Instant, u16)>,
}

impl Store {
    fn prune(&mut self, now: Instant) {
        self.entries.retain(|_, entry| entry.expires > now);
    }

    fn start(
        &mut self,
        remote: &[u8],
        nonce: Option<Hash>,
        now: Instant,
    ) -> Result<AcodePairingReplyV1> {
        let peer = digest(remote);
        ensure!(nonce != Some([0; 32]), "invalid pairing challenge");
        if self.entries.len() >= MAX_PENDING
            || self.entries.values().any(|value| {
                value.phone == Some(peer)
                    || value
                        .challenge
                        .as_ref()
                        .is_some_and(|c| digest(&c.desktop_public_key) == peer)
            })
        {
            return Ok(AcodePairingReplyV1::Unavailable);
        }
        let mut id = [0; 32];
        OsRng
            .try_fill_bytes(&mut id)
            .map_err(|_| anyhow::anyhow!("pairing entropy unavailable"))?;
        ensure!(
            id != [0; 32] && !self.entries.contains_key(&id),
            "invalid random pairing id"
        );
        let expires = now + TTL;
        let valid_until_ms = wall_ms()?
            .checked_add(TTL.as_millis() as u64)
            .context("pairing clock unavailable")?;
        let (entry, reply) = if let Some(nonce) = nonce {
            let challenge = AcodePairingChallengeV1 {
                id,
                desktop_public_key: remote.to_vec(),
                nonce,
                valid_until_ms,
            };
            (
                Entry {
                    expires,
                    valid_until_ms,
                    phone: None,
                    code: None,
                    challenge: Some(challenge.clone()),
                    approval: None,
                },
                AcodePairingReplyV1::Challenge(challenge),
            )
        } else {
            let code = OsRng.gen_range(10_000_000..100_000_000);
            if self.entries.values().any(|value| value.code == Some(code)) {
                return Ok(AcodePairingReplyV1::Unavailable);
            }
            (
                Entry {
                    expires,
                    valid_until_ms,
                    phone: Some(peer),
                    code: Some(code),
                    challenge: None,
                    approval: None,
                },
                AcodePairingReplyV1::Short { id, code },
            )
        };
        self.entries.insert(id, entry);
        Ok(reply)
    }

    fn claim(
        &mut self,
        remote: &[u8],
        code: u32,
        nonce: Hash,
        now: Instant,
    ) -> AcodePairingReplyV1 {
        let peer = digest(remote);
        if !(10_000_000..100_000_000).contains(&code) || nonce == [0; 32] {
            return AcodePairingReplyV1::Unavailable;
        }
        let window = self.failed_codes.get_or_insert((now, 0));
        if now.duration_since(window.0) >= GUESS_WINDOW {
            *window = (now, 0);
        }
        if window.1 >= MAX_FAILED_CODES {
            return AcodePairingReplyV1::Unavailable;
        }
        if self.entries.values().any(|entry| {
            entry
                .challenge
                .as_ref()
                .is_some_and(|item| digest(&item.desktop_public_key) == peer)
        }) {
            return AcodePairingReplyV1::Unavailable;
        }
        let Some((&id, entry)) = self
            .entries
            .iter_mut()
            .find(|(_, entry)| entry.code == Some(code))
        else {
            window.1 += 1;
            return AcodePairingReplyV1::Unavailable;
        };
        if entry.phone == Some(peer) {
            return AcodePairingReplyV1::Unavailable;
        }
        entry.code = None;
        let challenge = AcodePairingChallengeV1 {
            id,
            desktop_public_key: remote.to_vec(),
            nonce,
            valid_until_ms: entry.valid_until_ms,
        };
        entry.challenge = Some(challenge.clone());
        AcodePairingReplyV1::Challenge(challenge)
    }

    fn review(&self, id: Hash, peer: Hash) -> Option<&Entry> {
        self.entries
            .get(&id)
            .filter(|entry| entry.phone.is_none_or(|phone| phone == peer))
    }

    fn seal(
        &mut self,
        challenge: &AcodePairingChallengeV1,
        peer: Hash,
        approval: AcodePairingApprovalV1,
    ) -> AcodePairingReplyV1 {
        match self.entries.get_mut(&challenge.id) {
            Some(entry)
                if entry.phone.is_none_or(|phone| phone == peer)
                    && entry.challenge.as_ref() == Some(challenge)
                    && entry.approval.is_none() =>
            {
                entry.approval = Some(approval);
                AcodePairingReplyV1::Accepted
            }
            _ => AcodePairingReplyV1::Unavailable,
        }
    }

    fn take(&mut self, id: Hash, peer: Hash) -> AcodePairingReplyV1 {
        let Some(entry) = self.entries.get_mut(&id).filter(|entry| {
            entry
                .challenge
                .as_ref()
                .is_some_and(|challenge| digest(&challenge.desktop_public_key) == peer)
        }) else {
            return AcodePairingReplyV1::Unavailable;
        };
        let Some(approval) = entry.approval.take() else {
            return AcodePairingReplyV1::Pending;
        };
        self.entries.remove(&id);
        AcodePairingReplyV1::Approved(approval)
    }
}

/// Checks both the grant signature and separate session signature. The
/// caller must independently resolve the number and verify the active owner
/// key against a trusted current finalized state before accepting login.
pub fn verify_acode_pairing_signatures_v1(
    verifier: &dyn TransportVerifier,
    pins: (u64, Hash, Hash),
    challenge: &AcodePairingChallengeV1,
    approval: &AcodePairingApprovalV1,
) -> Result<SignedApplicationGrantV1> {
    ensure!(
        approval.session_signature.len() == MLDSA65_SIGNATURE_BYTES,
        "invalid pairing signature"
    );
    let message =
        acode_pairing_signing_bytes_v1(pins, challenge, &approval.number, &approval.signed_grant)?;
    let grant = SignedApplicationGrantV1::decode(&approval.signed_grant)?;
    let key_ref = derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, &grant.public_key);
    ensure!(
        key_ref == grant.intent.issuer_key_ref,
        "invalid pairing issuer"
    );
    verifier.verify(
        &grant.public_key,
        &grant.intent.signing_bytes()?,
        APPLICATION_CONTEXT_V1,
        &grant.signature,
    )?;
    verifier.verify(
        &grant.public_key,
        &message,
        ACODE_PAIRING_CONTEXT_V1,
        &approval.session_signature,
    )?;

    Ok(grant)
}

async fn verify_approval(
    reader: &query_carrier::Ingress,
    signer: &TransportIdentity,
    pins: (u64, Hash, Hash),
    challenge: &AcodePairingChallengeV1,
    approval: &AcodePairingApprovalV1,
) -> Result<()> {
    let origin = origin(&approval.number)?;
    let (chain_id, genesis, _) = pins;
    let grant = verify_acode_pairing_signatures_v1(signer, pins, challenge, approval)?;
    let selector = &grant.intent.selector;
    let Answer::UcaOrigin(UcaOriginStateV1::Present {
        origin: found,
        identity,
        height,
        state_root,
    }) = reader
        .locator_authority_read(Query::UcaOrigin {
            chain_id,
            genesis,
            selector: UcaOriginSelectorV1::Origin(origin),
        })
        .await?
    else {
        anyhow::bail!("pairing owner has no finalized origin");
    };
    ensure!(
        found == origin && identity == selector.identity,
        "pairing owner identity differs"
    );
    let Answer::UcaIdentity(IdentityStateV1::Present(view)) = reader
        .locator_authority_read(Query::UcaIdentity {
            chain_id,
            genesis,
            identity,
        })
        .await?
    else {
        anyhow::bail!("pairing owner has no finalized identity");
    };
    ensure!(
        (view.height, view.state_root) == (height, state_root)
            && view.status == IdentityStatusV1::Active
            && view.primary_key_ref == grant.intent.issuer_key_ref
            && height
                .checked_add(1)
                .is_some_and(|next| (grant.intent.valid_from_height
                    ..grant.intent.valid_until_height)
                    .contains(&next)),
        "pairing owner or grant window is inactive"
    );
    Ok(())
}

pub(super) async fn dispatch(
    store: &Mutex<Store>,
    reader: &query_carrier::Ingress,
    signer: &TransportIdentity,
    pins: (u64, Hash, Hash),
    remote: &[u8],
    raw: &[u8],
) -> Result<AcodePairingReplyV1> {
    let request: AcodePairingRequestV1 =
        postcard::from_bytes(raw).map_err(|_| anyhow::anyhow!("invalid pairing request"))?;
    ensure!(
        postcard::to_allocvec(&request)? == raw,
        "noncanonical pairing request"
    );
    let peer = digest(remote);
    let lock = || {
        store
            .lock()
            .map_err(|_| anyhow::anyhow!("pairing capacity unavailable"))
    };
    let challenge = {
        let mut state = lock()?;
        let now = Instant::now();
        state.prune(now);
        match request {
            AcodePairingRequestV1::OpenQr { nonce } => {
                return state.start(remote, Some(nonce), now)
            }
            AcodePairingRequestV1::OpenShort => return state.start(remote, None, now),
            AcodePairingRequestV1::ClaimShort { code, nonce } => {
                return Ok(state.claim(remote, code, nonce, now))
            }
            AcodePairingRequestV1::Take { id } => return Ok(state.take(id, peer)),
            AcodePairingRequestV1::Review { id } => {
                return Ok(match state.review(id, peer) {
                    None => AcodePairingReplyV1::Unavailable,
                    Some(entry) => entry
                        .challenge
                        .clone()
                        .map_or(AcodePairingReplyV1::Pending, AcodePairingReplyV1::Challenge),
                })
            }
            AcodePairingRequestV1::Approve { id, .. } => state
                .review(id, peer)
                .filter(|entry| entry.approval.is_none())
                .and_then(|entry| entry.challenge.clone()),
        }
    };
    let Some(challenge) = challenge else {
        return Ok(AcodePairingReplyV1::Unavailable);
    };
    if digest(&challenge.desktop_public_key) == peer {
        return Ok(AcodePairingReplyV1::Unavailable);
    }
    let AcodePairingRequestV1::Approve { approval, .. } = request else {
        unreachable!()
    };
    if verify_approval(reader, signer, pins, &challenge, &approval)
        .await
        .is_err()
    {
        return Ok(AcodePairingReplyV1::Unavailable);
    }
    let mut state = lock()?;
    state.prune(Instant::now());
    Ok(state.seal(&challenge, peer, approval))
}

/// One request on the existing pinned UCA carrier. Use the same pinned
/// service record for a pairing's lifetime. Unavailable does not authorize
/// retry on a different broker; start a fresh pairing after route loss.
pub async fn exchange_acode_pairing_v1(
    scope: &IrohScopeV1,
    route: &PeerSignedRelayRecordV1,
    identity: &TransportIdentity,
    pins: (u64, Hash, Hash),
    request: &AcodePairingRequestV1,
) -> Result<AcodePairingReplyV1> {
    super::uca_write::exchange_pairing(scope, route, identity, pins, request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_numbers_and_session_binding_use_existing_novonet_grant() -> Result<()> {
        use novovm_protocol::{
            native_query::UcaIdentityIdV1,
            uca_application::{ApplicationGrantIntentV1, ApplicationGrantSelectorV1},
            uca_number::ProofPositionV2,
        };
        let legacy = UcaOriginV1 {
            height: 10,
            index: 0,
        };
        let v1 = legacy.to_string();
        let v2 = ProofPositionV2::identity(legacy).to_string();
        assert_eq!(origin(&v1)?, legacy);
        assert_eq!(origin(&v2)?, legacy);
        assert!(origin(&ProofPositionV2::receiving(legacy).to_string()).is_err());
        let pins = (781, [1; 32], [2; 32]);
        let mut challenge = AcodePairingChallengeV1 {
            id: [3; 32],
            desktop_public_key: vec![4; MLDSA65_PUBLIC_KEY_BYTES],
            nonce: [5; 32],
            valid_until_ms: wall_ms()? + 1000,
        };
        let identity = UcaIdentityIdV1::new("test-origin").map_err(anyhow::Error::msg)?;
        let mut signed = SignedApplicationGrantV1 {
            intent: ApplicationGrantIntentV1 {
                selector: ApplicationGrantSelectorV1::novonet_self_device(
                    pins.0,
                    pins.1,
                    identity,
                    &challenge.desktop_public_key,
                ),
                issuer_key_ref: [6; 32],
                expected_revision: 0,
                valid_from_height: 20,
                valid_until_height: 30,
                action: ApplicationGrantActionV1::Authorize {
                    not_before_height: 20,
                    expires_at_height: 40,
                },
            },
            public_key: vec![7; MLDSA65_PUBLIC_KEY_BYTES],
            signature: vec![8; MLDSA65_SIGNATURE_BYTES],
        };
        let raw = signed.encode()?;
        let message = acode_pairing_signing_bytes_v1(pins, &challenge, &v1, &raw)?;
        assert_ne!(message, signed.intent.signing_bytes()?);
        challenge.nonce[0] ^= 1;
        assert_ne!(
            message,
            acode_pairing_signing_bytes_v1(pins, &challenge, &v1, &raw)?
        );
        assert!(
            acode_pairing_signing_bytes_v1((783, pins.1, pins.2), &challenge, &v1, &raw).is_err()
        );
        signed.intent.selector.application = [9; 32];
        assert!(acode_pairing_signing_bytes_v1(pins, &challenge, &v1, &signed.encode()?).is_err());
        challenge.desktop_public_key[0] ^= 1;
        assert!(acode_pairing_signing_bytes_v1(pins, &challenge, &v1, &raw).is_err());
        Ok(())
    }

    #[test]
    fn short_code_binds_one_desktop_and_only_it_consumes() -> Result<()> {
        let mut store = Store::default();
        let now = Instant::now();
        let AcodePairingReplyV1::Short { id, code } = store.start(&[1; 1952], None, now)? else {
            panic!("missing short pairing")
        };
        assert!(store.review(id, digest(&[3; 1952])).is_none());
        let AcodePairingReplyV1::Challenge(challenge) = store.claim(&[3; 1952], code, [4; 32], now)
        else {
            panic!("missing claim")
        };
        assert_eq!(
            challenge.desktop_public_key,
            vec![3; MLDSA65_PUBLIC_KEY_BYTES]
        );
        assert!(matches!(
            store.claim(&[5; 1952], code, [4; 32], now),
            AcodePairingReplyV1::Unavailable
        ));
        let approval = AcodePairingApprovalV1 {
            number: String::new(),
            signed_grant: vec![],
            session_signature: vec![],
        };
        // These store tests exercise the stage after the real verifier.
        assert!(matches!(
            store.seal(&challenge, digest(&[5; 1952]), approval.clone()),
            AcodePairingReplyV1::Unavailable
        ));
        assert!(matches!(
            store.seal(&challenge, digest(&[1; 1952]), approval.clone()),
            AcodePairingReplyV1::Accepted
        ));
        assert!(matches!(
            store.seal(&challenge, digest(&[1; 1952]), approval),
            AcodePairingReplyV1::Unavailable
        ));
        assert!(matches!(
            store.take(id, digest(&[5; 1952])),
            AcodePairingReplyV1::Unavailable
        ));
        assert!(matches!(
            store.take(id, digest(&[3; 1952])),
            AcodePairingReplyV1::Approved(_)
        ));
        assert!(matches!(
            store.take(id, digest(&[3; 1952])),
            AcodePairingReplyV1::Unavailable
        ));
        Ok(())
    }

    #[test]
    fn short_guesses_are_bounded_and_qr_expires() -> Result<()> {
        let mut store = Store::default();
        let now = Instant::now();
        let AcodePairingReplyV1::Short { code, .. } = store.start(&[1; 1952], None, now)? else {
            panic!("missing short pairing")
        };
        let incorrect = if code == 10_000_000 {
            10_000_001
        } else {
            10_000_000
        };
        for _ in 0..MAX_FAILED_CODES {
            assert!(matches!(
                store.claim(&[3; 1952], incorrect, [4; 32], now),
                AcodePairingReplyV1::Unavailable
            ));
        }
        assert!(matches!(
            store.claim(&[3; 1952], code, [4; 32], now),
            AcodePairingReplyV1::Unavailable
        ));
        assert!(matches!(
            store.claim(&[3; 1952], code, [4; 32], now + GUESS_WINDOW),
            AcodePairingReplyV1::Challenge(_)
        ));
        let AcodePairingReplyV1::Challenge(challenge) =
            store.start(&[5; 1952], Some([6; 32]), now)?
        else {
            panic!("missing QR pairing")
        };
        store.prune(now + TTL);
        assert!(store.review(challenge.id, digest(&[1; 1952])).is_none());
        Ok(())
    }
}
