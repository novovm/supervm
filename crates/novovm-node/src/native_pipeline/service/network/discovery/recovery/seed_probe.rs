//! A signed directory can bootstrap one reciprocal UDP challenge. Its local
//! address pin never enters the route book, pair selector, or publication.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Clone)]
pub(super) struct SeedProbe {
    pin: Arc<ObserverProbePin>,
    proof: Arc<Mutex<Option<Proof>>>,
}

struct Proof {
    head: relay::CertifiedHead,
    record: PeerSignedRelayRecordV1,
    revision: u64,
    expires: u64,
    until: Instant,
}

impl Proof {
    fn live(&self, head: Option<relay::CertifiedHead>, wall: u64, now: Instant) -> bool {
        Some(self.head) == head
            && self.record.issued_at_ms <= wall
            && wall < self.expires
            && now < self.until
    }
}

impl SeedProbe {
    pub(super) fn new(pin: ObserverProbePin) -> Self {
        Self {
            pin: Arc::new(pin),
            proof: Default::default(),
        }
    }

    pub(super) fn matches(&self, key: &[u8]) -> bool {
        self.pin
            .transport_sha256
            .eq_ignore_ascii_case(&format!("{:x}", Sha256::digest(key)))
    }

    // Called only with the decoded response to NODE_GET on the bound seed
    // channel. A cached dial coordinate alone grants no permission to probe.
    pub(super) async fn verify(
        &self,
        record: &PeerSignedRelayRecordV1,
        expiry: u64,
        floor: u64,
        reader: query_carrier::Ingress,
        pins: Pins,
        finality: &tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
    ) -> Result<()> {
        self.validate_record(record, floor, pins)?;
        let position = ProofPositionV2::identity(
            novovm_protocol::uca_number::parse_identity_number(&self.pin.uca)?,
        );
        let grant =
            locator_device_grant(reader, pins, position, record.relay_public_key.clone()).await?;
        let head = (grant.height, grant.state_root);
        ensure!(
            *finality.borrow() == Some(head),
            "observer grant head changed"
        );
        self.accept(
            record,
            expiry,
            grant.revision,
            head,
            wall_ms()?,
            Instant::now(),
        )
    }

    fn validate_record(
        &self,
        record: &PeerSignedRelayRecordV1,
        floor: u64,
        pins: Pins,
    ) -> Result<()> {
        ensure!(
            record.record_id == native_locator_id_v1(pins)
                && record.sequence >= floor
                && self.matches(&record.relay_public_key)
                && record.endpoints.len() == 1
                && IrohServiceEndpointV1::from_record(record)?.endpoint()?.uri
                    == record.endpoints[0].uri,
            "observer bootstrap must be the pinned carrier-only seed"
        );
        Ok(())
    }

    fn accept(
        &self,
        record: &PeerSignedRelayRecordV1,
        expiry: u64,
        revision: u64,
        head: relay::CertifiedHead,
        wall: u64,
        now: Instant,
    ) -> Result<()> {
        let mut expires = expiry.min(record.expires_at_ms);
        ensure!(
            record.sequence > 0 && revision > 0 && record.issued_at_ms <= wall && expires > wall,
            "inactive observer seed"
        );
        let mut until = now + Duration::from_millis(expires - wall);
        let mut slot = self
            .proof
            .lock()
            .map_err(|_| anyhow::anyhow!("observer seed lock"))?;
        if let Some(old) = slot.as_ref() {
            ensure!(
                head.0 >= old.head.0
                    && (head.0 != old.head.0 || head == old.head)
                    && revision >= old.revision
                    && record.sequence >= old.record.sequence,
                "observer seed rollback"
            );
            if record.sequence == old.record.sequence {
                ensure!(*record == old.record, "conflicting observer seed");
                expires = expires.min(old.expires);
                until = until.min(old.until);
            }
        }
        *slot = Some(Proof {
            head,
            record: record.clone(),
            revision,
            expires,
            until,
        });
        Ok(())
    }

    pub(super) fn current(
        &self,
        head: Option<relay::CertifiedHead>,
        wall: u64,
        now: Instant,
    ) -> Option<Vec<u8>> {
        let slot = self.proof.lock().ok()?;
        let proof = slot.as_ref()?;
        proof
            .live(head, wall, now)
            .then(|| proof.record.relay_public_key.clone())
    }

    pub(super) fn resolver(
        &self,
        finality: tokio::sync::watch::Receiver<Option<relay::CertifiedHead>>,
    ) -> Arc<dyn Fn(u64) -> Option<SocketAddr> + Send + Sync> {
        let proof = Arc::downgrade(&self.proof);
        let address = self.pin.address;
        Arc::new(move |wall| {
            let head = *finality.borrow();
            let proof = proof.upgrade()?;
            let slot = proof.lock().ok()?;
            slot.as_ref()?
                .live(head, wall, Instant::now())
                .then_some(address)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reciprocal_seed_requires_fresh_bound_record_and_current_grant() -> Result<()> {
        use crate::native_pipeline::consensus::native::tests::separated_material;
        let (_, keys, domain, _) = separated_material()?;
        let pins = (domain.chain_id, domain.genesis, domain.protocol);
        let wall = wall_ms()?;
        let now = Instant::now();
        let endpoint = IrohServiceEndpointV1 {
            instance: [1; 32],
            address: IrohAddressV1 {
                endpoint_key: ed25519_dalek::SigningKey::from_bytes(&[17; 32])
                    .verifying_key()
                    .to_bytes(),
                direct: vec!["127.0.0.1:12345".parse()?],
                relays: Vec::new(),
            },
        }
        .endpoint()?;
        let record = sign_relay_record_v1(
            &keys[0],
            native_locator_id_v1(pins),
            vec![endpoint],
            wall,
            wall + 120_000,
            7,
        )?;
        let wire = encode_node_locator_v1(&record, pins)?;
        let key = keys[0].public_key();
        let record = decode_node_locator_v1(&wire, key, pins, wall, &keys[1])?;
        let address = "12.1.1.2:48002".parse()?;
        let seed = SeedProbe::new(ObserverProbePin {
            uca: "301300".into(),
            address,
            transport_sha256: format!("{:X}", Sha256::digest(key)),
        });
        let head = (9, [7; 32]);
        let (tx, rx) = tokio::sync::watch::channel(Some(head));
        let resolve = seed.resolver(rx);
        assert_eq!(resolve(wall), None);
        assert!(!seed.matches(keys[1].public_key()));
        seed.validate_record(&record, 7, pins)?;
        let mut not_a_directory = record.clone();
        not_a_directory.endpoints[0].uri.push_str("/unexpected");
        assert!(seed.validate_record(&not_a_directory, 7, pins).is_err());
        assert!(seed.validate_record(&record, 8, pins).is_err());
        assert!(seed
            .validate_record(&record, 7, (pins.0 + 1, pins.1, pins.2))
            .is_err());
        assert!(seed.accept(&record, wall, 1, head, wall, now).is_err());
        assert!(seed
            .accept(&record, wall + 10_000, 0, head, wall, now)
            .is_err());
        seed.accept(&record, wall + 10_000, 1, head, wall, now)?;
        assert_eq!(resolve(wall), Some(address));
        let higher = (10, [9; 32]);
        tx.send_replace(Some(higher));
        assert_eq!(resolve(wall), None);
        seed.accept(&record, wall + 30_000, 1, higher, wall, now)?;
        assert_eq!(resolve(wall), Some(address));
        assert_eq!(resolve(wall + 10_000), None);
        assert_eq!(
            seed.current(Some(higher), wall, now + Duration::from_secs(10)),
            None
        );
        assert!(seed
            .accept(&record, wall + 20_000, 1, head, wall, now)
            .is_err());
        drop(seed);
        assert_eq!(resolve(wall), None);
        Ok(())
    }
}
