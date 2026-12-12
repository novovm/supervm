use super::*;
use novovm_network::{
    duplex::{
        byte_stream::RelayByteStreamControlV1,
        product_relay_client::{ProductRelayClientConfigV1, ProductRelayTlsTrustV1},
    },
    tls_transport::TlsScopeV1,
};
use novovm_protocol::uca_number::ProofPositionV2;
use tokio::sync::watch;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::native_pipeline::service) struct Config {
    /// Independently provisioned protected TLS endpoint identity.
    pub(super) identity_file: PathBuf,
    relays: Vec<ProductRelayClientConfigV1>,
    peers: Vec<PeerConfig>,
    /// Dedicated observation identities, never business peers or TLS endpoints.
    #[serde(default)]
    udp_observers: Option<[ObserverPin; 2]>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ObserverPin {
    transport_key_hex: String,
    uca_number: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerConfig {
    transport_key_hex: String,
    uca_number: String,
    tls_endpoint_key_hex: String,
}

struct Peer {
    uca: ProofPositionV2,
    tls_key: [u8; 32],
}

pub(super) struct Carrier {
    scope: TlsScopeV1,
    relays: Vec<ProductRelayClientConfigV1>,
    peers: Vec<Option<Peer>>,
    local: ProofPositionV2,
}

pub(super) struct HandoffAuthorization {
    local: watch::Receiver<Option<relay::LocalUcaVerdict>>,
    remote: watch::Receiver<Option<relay::LocalUcaVerdict>>,
}

impl HandoffAuthorization {
    pub(super) fn permits(&self, head: Option<relay::CertifiedHead>) -> bool {
        head.is_some_and(|head| {
            *self.local.borrow() == Some((head, true))
                && *self.remote.borrow() == Some((head, true))
        })
    }
}

/// Validator pins contain a full ML-DSA-65 key, unlike a 32-byte TLS endpoint.
fn transport_key(text: &str) -> Result<Vec<u8>> {
    use novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES;
    let text = text.strip_prefix("0x").unwrap_or(text);
    ensure!(
        text.len() == 2 * MLDSA65_PUBLIC_KEY_BYTES && text.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected full ML-DSA-65 validator transport key"
    );
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).context("invalid transport key hex"))
        .collect()
}

fn validate_relay(config: &ProductRelayClientConfigV1) -> Result<()> {
    let endpoint = url::Url::parse(&config.endpoint).context("invalid native TLS relay URL")?;
    ensure!(
        endpoint.scheme() == "wss"
            && endpoint.port_or_known_default() == Some(443)
            && endpoint.host_str().is_some()
            && endpoint.username().is_empty()
            && endpoint.password().is_none()
            && endpoint.fragment().is_none()
            && !config.expected_relay_peer_id.is_empty()
            && !matches!(
                config.tls_trust,
                ProductRelayTlsTrustV1::NodeKeyBoundEncrypted
            ),
        "native relay requires approved WSS port 443, a pinned relay identity and production TLS trust"
    );
    Ok(())
}

impl Config {
    pub(super) fn recovery_targets(&self) -> Result<Vec<(ProofPositionV2, Vec<u8>)>> {
        self.peers
            .iter()
            .map(|pin| {
                let uca: ProofPositionV2 = pin.uca_number.parse()?;
                ensure!(
                    uca.block_height != 0 && uca.proof_index == ProofPositionV2::IDENTITY,
                    "native TLS peer pin requires a permanent UCA number"
                );
                Ok((uca, transport_key(&pin.transport_key_hex)?))
            })
            .collect()
    }

    pub(super) fn observer_targets(
        &self,
        validators: &[Vec<u8>],
        identity: &TransportIdentity,
        local: ProofPositionV2,
    ) -> Result<Option<[(ProofPositionV2, Vec<u8>); 2]>> {
        let Some(pins) = &self.udp_observers else {
            return Ok(None);
        };
        let parse = |pin: &ObserverPin| -> Result<_> {
            let uca: ProofPositionV2 = pin.uca_number.parse()?;
            let key = transport_key(&pin.transport_key_hex)?;
            ensure!(
                uca.block_height != 0
                    && uca.proof_index == ProofPositionV2::IDENTITY
                    && uca != local
                    && key != identity.public_key()
                    && !validators.contains(&key),
                "UDP observer must be a separate permanent identity"
            );
            Ok((uca, key))
        };
        let a = parse(&pins[0])?;
        let b = parse(&pins[1])?;
        ensure!(a.0 != b.0 && a.1 != b.1, "duplicate UDP observer");
        Ok(Some([a, b]))
    }

    pub(super) fn resolve(&mut self, base: &Path) -> Result<()> {
        self.identity_file = base.join(&self.identity_file);
        ensure!(
            !self.relays.is_empty(),
            "native TLS relay allowlist is empty"
        );
        for relay in &mut self.relays {
            validate_relay(relay)?;
            if let ProductRelayTlsTrustV1::ExplicitCa { certificate_path } = &mut relay.tls_trust {
                *certificate_path = base.join(&*certificate_path);
            }
        }
        Ok(())
    }

    pub(super) fn configured_peers(&self, keys: &[Vec<u8>]) -> Result<Vec<bool>> {
        let mut selected = vec![false; keys.len()];
        for pin in &self.peers {
            let key = transport_key(&pin.transport_key_hex)?;
            let index = keys
                .iter()
                .position(|expected| expected == &key)
                .context("native TLS pin is outside configured validator transport keys")?;
            ensure!(!selected[index], "repeated native TLS peer pin");
            selected[index] = true;
        }
        Ok(selected)
    }

    pub(super) fn open(
        &self,
        keys: &[Vec<u8>],
        local_key: &[u8],
        chain: u64,
        local: ProofPositionV2,
        stop: Arc<AtomicBool>,
    ) -> Result<Carrier> {
        let seed =
            novovm_relay::purpose_keys::carrier::read(&self.identity_file, chain, local_key)?;
        let scope = TlsScopeV1::new_owned_continuous_v1(seed, move || {
            ensure!(!stop.load(Ordering::Acquire), "NOVONET owner stopped");
            Ok(())
        })?;
        let mut peers = keys.iter().map(|_| None).collect::<Vec<_>>();
        ensure!(!self.peers.is_empty(), "native TLS relay peer pins missing");
        let mut tls_keys = BTreeSet::from([scope.endpoint_key()]);
        for pin in &self.peers {
            let key = transport_key(&pin.transport_key_hex)?;
            let uca: ProofPositionV2 = pin.uca_number.parse()?;
            let tls_key: [u8; 32] = super::super::config::decode_hex(&pin.tls_endpoint_key_hex)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("native TLS endpoint key length"))?;
            let index = keys
                .iter()
                .position(|expected| expected == &key)
                .context("native TLS pin is outside configured validator transport keys")?;
            ensure!(
                key != local_key
                    && uca.block_height != 0
                    && uca.proof_index == ProofPositionV2::IDENTITY
                    && tls_keys.insert(tls_key)
                    && peers[index].is_none(),
                "invalid or repeated native TLS peer pin"
            );
            peers[index] = Some(Peer { uca, tls_key });
        }
        Ok(Carrier {
            scope,
            relays: self.relays.clone(),
            peers,
            local,
        })
    }
}

impl Carrier {
    pub(super) fn has_peer(&self, index: usize) -> bool {
        self.peers.get(index).is_some_and(Option::is_some)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn attempt(
        &self,
        index: usize,
        identity: TransportIdentity,
        key: Vec<u8>,
        pins: (u64, [u8; 32], [u8; 32]),
        queries: query_carrier::Ingress,
        finality: watch::Receiver<Option<relay::CertifiedHead>>,
        views: Arc<Mutex<Vec<PeerView>>>,
        connected: mpsc::SyncSender<Connected>,
        stop: Arc<AtomicBool>,
    ) -> Option<CarrierAttempt<'_>> {
        let peer = self.peers.get(index)?.as_ref()?;
        let adopted = Arc::new(AtomicBool::new(false));
        let flag = adopted.clone();
        Some(CarrierAttempt {
            // Only signed Iroh paths have Iroh coordinates to quarantine.
            coordinates: Vec::new(),
            adopted,
            future: Box::pin(async move {
                let (local_tx, local_checked) = watch::channel(None);
                let (remote_tx, remote_checked) = watch::channel(None);
                let adoption = HandoffAuthorization {
                    local: local_checked.clone(),
                    remote: remote_checked.clone(),
                };
                let local_guard = relay::LocalUcaAdmission {
                    finality: finality.clone(),
                    checked: local_checked,
                };
                let remote_guard = relay::LocalUcaAdmission {
                    finality: finality.clone(),
                    checked: remote_checked,
                };
                let local_proof = relay::watch_local_uca(
                    Some(self.local),
                    pins,
                    identity.public_key().to_vec(),
                    queries.clone(),
                    finality.clone(),
                    local_tx,
                );
                let remote_proof = relay::watch_local_uca(
                    Some(peer.uca),
                    pins,
                    key.clone(),
                    queries,
                    finality,
                    remote_tx,
                );
                let connect = async {
                    let initiator = identity.public_key() < key.as_slice();
                    let control = RelayByteStreamControlV1::new(
                        Instant::now() + Duration::from_secs(120),
                        move || {
                            if stop.load(Ordering::Acquire) {
                                Err(std::io::Error::new(
                                    std::io::ErrorKind::Interrupted,
                                    "NOVONET owner stopped",
                                ))
                            } else {
                                Ok(())
                            }
                        },
                    )?;
                    let (stream, _, _) = self
                        .scope
                        .open_native_relay(
                            identity.clone(),
                            self.relays.clone(),
                            key.clone(),
                            peer.tls_key,
                            initiator,
                            control,
                        )
                        .await?;
                    let mut stream = CarrierStreamV1::from(stream);
                    let channel = authenticate_structured_bound_session_observed(
                        &mut stream,
                        &identity,
                        key,
                        initiator,
                        &mut HandshakeReplayCacheV1::new(8),
                        &mut |_, _| Ok(()),
                    )
                    .await?;
                    object_connection(
                        stream,
                        channel,
                        index,
                        initiator,
                        pins,
                        views,
                        connected,
                        flag,
                        Some(adoption),
                    )
                    .await
                };
                tokio::select! {
                    result = local_proof => result,
                    result = remote_proof => result,
                    result = local_guard.serve(remote_guard.serve(connect)) => result,
                }
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_handoff_requires_both_current_devices() {
        let head = (17, [9; 32]);
        let newer = (18, [8; 32]);
        let (local, local_rx) = watch::channel(Some((head, true)));
        let (remote, remote_rx) = watch::channel(Some((head, true)));
        let guard = HandoffAuthorization {
            local: local_rx,
            remote: remote_rx,
        };
        assert!(guard.permits(Some(head)));
        assert!(!guard.permits(None));
        assert!(!guard.permits(Some(newer)));
        local.send_replace(Some((newer, true)));
        remote.send_replace(Some((newer, false)));
        assert!(!guard.permits(Some(newer)));
        remote.send_replace(Some((newer, true)));
        assert!(guard.permits(Some(newer)));
    }

    #[test]
    fn native_tls_full_validator_pin_is_not_a_tls_endpoint() {
        let key = vec![0xab; novovm_protocol::uca_spend::MLDSA65_PUBLIC_KEY_BYTES];
        let pin = "ab".repeat(key.len());
        assert_eq!(transport_key(&pin).unwrap(), key);
        assert_eq!(transport_key(&format!("0x{pin}")).unwrap(), key);
        assert!(transport_key(&pin[..64]).is_err());
        assert!(transport_key(&format!("{pin}00")).is_err());
        assert!(transport_key(&format!("+1{}", &pin[2..])).is_err());
    }

    #[test]
    fn native_tls_bootstrap_rejects_cleartext_non_443_and_fixture_trust() {
        let mut relay = ProductRelayClientConfigV1 {
            endpoint: "wss://relay.example:443/native".into(),
            expected_relay_peer_id: "approved-relay".into(),
            connect_timeout_ms: 1000,
            read_timeout_ms: 1000,
            tls_trust: ProductRelayTlsTrustV1::NativeWebPki,
        };
        assert!(validate_relay(&relay).is_ok());
        for endpoint in [
            "ws://relay.example:443",
            "wss://relay.example:8443",
            "wss://user@relay.example",
        ] {
            relay.endpoint = endpoint.into();
            assert!(validate_relay(&relay).is_err());
        }
        relay.endpoint = "wss://relay.example".into();
        relay.tls_trust = ProductRelayTlsTrustV1::NodeKeyBoundEncrypted;
        assert!(validate_relay(&relay).is_err());
    }
}
