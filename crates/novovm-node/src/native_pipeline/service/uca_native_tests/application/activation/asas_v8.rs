//! Real V8 ledger for a C/F login run. Marker files coordinate the two devices.
use super::*;
use crate::native_pipeline::{
    proof::uca_authority::UcaAuthorityClaimV1,
    service::client::operator::{ClientConfig, receipt_proof::FinalityVerifier},
};
use novovm_adapter_api::{UcaKeyAlgo, uca_key_binding::derive_primary_key_ref_from_binding_v1};
use novovm_protocol::{asas_login::application_id, uca_number::UcaOriginV1};
use std::{
    fs,
    path::{Path, PathBuf},
    thread::sleep,
};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Peers {
    service: Vec<u8>,
    device: Vec<u8>,
}

fn key_ref(public: &[u8]) -> Result<[u8; 32]> {
    ensure!(
        public.len() == 1952 && public.iter().any(|byte| *byte != 0),
        "ML-DSA-65 public key required"
    );
    Ok(
        derive_primary_key_ref_from_binding_v1(UcaKeyAlgo::Mldsa65, public)
            .as_slice()
            .try_into()?,
    )
}

pub(super) struct Lab<'a> {
    pub directory: PathBuf,
    pub runtime: &'a AoemExecFacade,
    pub key: &'a novovm_exec::pq_signature::MldsaKeyPair,
    pub issuer: [u8; 32],
    pub base: &'a ApplicationGrantSelectorV1,
    pub origin: UcaOriginV1,
    pub config: &'a ResidentConfig,
    pub verifier: &'a FinalityVerifier,
    pub nodes: &'a mut [rpc::RpcLifecycle],
    pub clients: &'a mut [client::NativeApplicationClient],
    pub ingress: usize,
}

impl Lab<'_> {
    fn publish(
        &mut self,
        selector: &ApplicationGrantSelectorV1,
        revision: u64,
        action: ApplicationGrantActionV1,
    ) -> Result<PublishedHead> {
        let height = self.nodes[0].node.controller.context().height;
        let signed = self.runtime.application_grant_signer_v1()?.sign(
            ApplicationGrantIntentV1 {
                selector: selector.clone(),
                issuer_key_ref: self.issuer,
                expected_revision: revision,
                valid_from_height: height,
                valid_until_height: height + 4,
                action,
            },
            &self.key.public_key,
            &self.key.expanded_secret_key,
        )?;
        send_application(self.nodes, &mut self.clients[self.ingress], &signed)?;
        let mut published = heads(self.nodes, self.clients, height, 0)?;
        Ok(published.remove(0))
    }

    fn wait(&mut self, marker: &str) -> Result<()> {
        let marker = self.directory.join(marker);
        let until = Instant::now() + std::time::Duration::from_secs(1200);
        while !marker.try_exists()? {
            ensure!(
                Instant::now() < until,
                "C/F isolated marker deadline: {}",
                marker.display()
            );
            tick(self.nodes)?;
            sleep(std::time::Duration::from_millis(2));
        }
        Ok(())
    }

    fn positive(
        &mut self,
        selector: &ApplicationGrantSelectorV1,
        revision: u64,
        label: &str,
        expires: u64,
    ) -> Result<()> {
        let parent = self.nodes[0].node.controller.parent();
        let height = parent.height + 1;
        let head = self.publish(
            selector,
            revision - 1,
            ApplicationGrantActionV1::Authorize {
                not_before_height: height,
                expires_at_height: expires,
            },
        )?;
        let view = grant_views(self.nodes, self.clients, selector, height)?;
        assert!(
            view.iter()
                .all(|row| row.permits_device_at_observed_height(selector, revision))
        );
        let claim = UcaAuthorityClaimV1::DeviceGrant {
            selector: selector.clone(),
            revision,
        };
        let mut wrong = selector.clone();
        wrong.device[0] ^= 1;
        authority_proof::check_certified(
            self.nodes,
            &mut self.clients[self.ingress],
            self.verifier,
            self.config,
            parent,
            (
                claim,
                UcaAuthorityClaimV1::DeviceGrant {
                    selector: wrong,
                    revision,
                },
            ),
            label,
        )?;
        record(
            &self.directory.join(format!("{label}.ready.json")),
            serde_json::json!({
                "selector":selector,"uca_number":self.origin.to_string(),"revision":revision,"height":head.height,
                "state_root":head.state_root,"expires_at_height":expires
            }),
        )
    }
}

fn record(path: &Path, value: serde_json::Value) -> Result<()> {
    use std::io::Write;
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)?
        .write_all(&serde_json::to_vec(&value)?)?;
    Ok(())
}

pub(super) fn exercise(mut lab: Lab<'_>) -> Result<()> {
    ensure!(
        lab.directory.is_absolute() && lab.directory.is_dir() && lab.base.chain_id == 781,
        "explicit C/F isolated V8 test domain required"
    );
    let peers: Peers = serde_json::from_slice(&fs::read(lab.directory.join("peers.json"))?)?;
    let selector = ApplicationGrantSelectorV1 {
        application: application_id(),
        service: key_ref(&peers.service)?,
        device: key_ref(&peers.device)?,
        ..lab.base.clone()
    };
    let genesis = &lab.config.genesis;
    let (_, observer_key) = config::test_custody::generate_transport_key(
        lab.config.database.parent().context("fixture owner")?,
        genesis.chain_id,
        "asas-v8-observer",
        &AoemConsensusCrypto::new(lab.runtime)?,
    )?;
    let profile = ClientConfig {
        chain_id: genesis.chain_id,
        genesis: genesis.genesis_config_commitment,
        protocol: genesis.protocol_commitment,
        validator_epoch: genesis.validator_epoch,
        validators: genesis.validators.clone(),
        node: NativePeerConfig {
            public_key: genesis.validators[0].public_key.clone(),
            address: lab.config.udp_addr,
        },
        bind_addr: "127.0.0.1:0".parse()?,
        transport_key_file: observer_key,
        library: lab.config.library.clone(),
        library_sha256: std::env::var("NOVOVM_UCA_NATIVE_TEST_LIBRARY_SHA256")?,
        timeout_ms: 8000,
    };
    record(
        &lab.directory.join("native-query.json"),
        serde_json::to_value(profile)?,
    )?;
    let height = lab.nodes[0].node.controller.context().height;
    lab.positive(&selector, 1, "revocation-positive", height + 32)?;
    lab.wait("revoke.go")?;
    let revoked = lab.publish(&selector, 1, ApplicationGrantActionV1::Revoke)?;
    for view in grant_views(lab.nodes, lab.clients, &selector, revoked.height)? {
        assert!(view.revoked);
        assert!(!view.permits_device_at_observed_height(&selector, 1));
    }
    record(
        &lab.directory.join("revoked.ready.json"),
        serde_json::json!({"height":revoked.height,"state_root":revoked.state_root}),
    )?;
    lab.wait("rearm.go")?;
    let height = lab.nodes[0].node.controller.context().height;
    lab.positive(&selector, 3, "expiry-positive", height + 1)?;
    lab.wait("expire.go")?;
    let base = lab.base.clone();
    let expired = lab.publish(&base, 1, ApplicationGrantActionV1::Revoke)?;
    for view in grant_views(lab.nodes, lab.clients, &selector, expired.height)? {
        assert!(!view.revoked);
        assert_eq!(view.height, view.expires_at_height);
        assert!(!view.permits_device_at_observed_height(&selector, 3));
    }
    record(
        &lab.directory.join("expired.ready.json"),
        serde_json::json!({"height":expired.height,"state_root":expired.state_root}),
    )?;
    lab.wait("done.go")
}
