use anyhow::{Context, Result};
use novovm_aoem_crypto::{AoemCrypto, AoemMldsaParameterSet, MldsaKeyPair, MldsaRuntime};
use novovm_network::{
    bound_session::ServicePeerPolicyV1,
    iroh_transport::{IrohConfigV1, IrohEndpointOwnerV1},
    mailbox_rpc::{serve_mailbox_prefetch_with_policy_v6, MailboxServiceV1},
    mailbox_seal::{seal_mailbox_object_v2, MailboxSecretV1},
    mailbox_store::{MailboxGrant, MailboxStore},
    product_overlay::TransportSignatureProvider,
    product_rendezvous_daemon::now_ms,
    product_service_lease::{serve_self_owned_node_selected_v4, NodeServiceV1},
};
use novovm_novonet::{
    open_mailbox, CarrierStreamV1, MailboxReplyV1, MailboxRequestV1, TransportIdentity,
};
use sha2::{Digest, Sha256};
use std::{env, path::Path, sync::Arc, time::Duration};

struct Provider {
    runtime: MldsaRuntime,
    held: MldsaKeyPair,
}

impl TransportSignatureProvider for Provider {
    fn public_key(&self) -> &[u8] {
        &self.held.public_key
    }
    fn sign(&self, message: &[u8], context: &[u8]) -> Result<Vec<u8>> {
        Ok(self.runtime.sign(
            self.public_key(),
            &self.held.expanded_secret_key,
            message,
            context,
        )?)
    }
    fn verify(&self, key: &[u8], message: &[u8], context: &[u8], signature: &[u8]) -> Result<()> {
        Ok(self.runtime.verify(key, message, context, signature)?)
    }
}

fn identity(runtime: &MldsaRuntime) -> Result<TransportIdentity> {
    TransportIdentity::new(Arc::new(Provider {
        runtime: runtime.clone(),
        held: runtime.generate_keypair()?,
    }))
}

fn local_config() -> Result<IrohConfigV1> {
    IrohConfigV1::new(&[], "127.0.0.1".parse()?)?.with_bind_address("127.0.0.1:0".parse()?)
}

#[tokio::test]
#[ignore = "requires the approved AOEM runtime; uses loopback production protocol"]
async fn authorized_ciphertext_survives_new_mailbox_session() -> Result<()> {
    let path = env::var_os("NOVOVM_AOEM_TEST_LIBRARY").context("approved runtime path")?;
    let hex = env::var("NOVOVM_AOEM_TEST_LIBRARY_SHA256")?;
    anyhow::ensure!(hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut pin = [0; 32];
    for (index, byte) in pin.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)?;
    }
    let aoem = AoemCrypto::open(Path::new(&path), pin)?;
    let runtime = aoem.mldsa(AoemMldsaParameterSet::MlDsa65)?;
    let node = identity(&runtime)?;
    let client = identity(&runtime)?;
    let private_dir = tempfile::tempdir()?;
    let store = MailboxStore::open(
        private_dir.path().join("novonet-qualification.sqlite"),
        Default::default(),
    )?;
    let service = MailboxServiceV1::new(store, node.clone());
    let client_pin = vec![client.public_key().to_vec()];
    let node_pin = node.public_key().to_vec();
    let (address, peer) = tokio::sync::oneshot::channel();
    let server_owner = IrohEndpointOwnerV1::bind(local_config()?, || Ok(())).await?;
    let client_owner = IrohEndpointOwnerV1::bind(local_config()?, || Ok(())).await?;
    let server = server_owner.with_continuous_service_v4(
        || Ok(()),
        |scope| {
            Box::pin(async move {
                address
                    .send(scope.address()?)
                    .map_err(|_| anyhow::anyhow!("client did not take server address"))?;
                for _ in 0..2 {
                    let mut stream: CarrierStreamV1<'_> = scope.accept_inbound().await?.into();
                    let (kind, _): (_, Option<()>) = serve_self_owned_node_selected_v4(
                        &mut stream,
                        || anyhow::bail!("unexpected legacy selector"),
                        || Ok(()),
                    )
                    .await?;
                    anyhow::ensure!(kind == NodeServiceV1::MailboxPrefetch);
                    serve_mailbox_prefetch_with_policy_v6(
                        stream,
                        &node,
                        ServicePeerPolicyV1::Pinned(&client_pin),
                        &service,
                        || Ok(()),
                    )
                    .await?;
                }
                Ok(())
            })
        },
    );

    let sender = client_owner.with_continuous_service_v4(
        || Ok(()),
        |scope| {
            Box::pin(async move {
                let address = peer.await?;
                let grant = MailboxGrant::generate()?;
                let mailbox_key = MailboxSecretV1::generate()?;
                let expires = i64::try_from(now_ms()? / 1000)? + 180;
                let payload = b"NOVONET mobile SDK qualification";
                let ciphertext =
                    seal_mailbox_object_v2(mailbox_key.public_key(), payload, &grant.id)?;
                let object: [u8; 32] = Sha256::digest(&ciphertext).into();

                let mut stream: CarrierStreamV1<'_> = scope.connect(&address).await?.into();
                let mut send = open_mailbox(&mut stream, &client, node_pin.clone()).await?;
                let registered = send
                    .request(MailboxRequestV1::Register {
                        mailbox: grant.id,
                        write: *grant.write.as_bytes(),
                        read: *grant.read.as_bytes(),
                        expires,
                    })
                    .await?;
                anyhow::ensure!(matches!(registered, MailboxReplyV1::Registered));
                let stored = send
                    .request(MailboxRequestV1::Put {
                        mailbox: grant.id,
                        write: *grant.write.as_bytes(),
                        object,
                        ciphertext: ciphertext.clone(),
                        expires,
                    })
                    .await?;
                let MailboxReplyV1::Stored(receipt) = stored else {
                    anyhow::bail!("no ciphertext custody receipt")
                };
                receipt.verify(&node_pin, grant.id, object, &ciphertext, expires, &client)?;
                send.finish().await?;
                drop(stream);

                let mut resumed_stream: CarrierStreamV1<'_> = scope.connect(&address).await?.into();
                let mut receive = open_mailbox(&mut resumed_stream, &client, node_pin).await?;
                let result = receive
                    .request(MailboxRequestV1::Fetch {
                        mailbox: grant.id,
                        read: *grant.read.as_bytes(),
                    })
                    .await?;
                let MailboxReplyV1::Object {
                    object: actual,
                    ciphertext: fetched,
                    digest,
                    ..
                } = result
                else {
                    anyhow::bail!("retained object unavailable after reconnect");
                };
                assert_eq!(actual, object);
                assert_eq!(fetched, ciphertext);
                assert_eq!(&*mailbox_key.open_object_v2(&fetched, &grant.id)?, payload);
                let consumed = receive
                    .request(MailboxRequestV1::Consume {
                        mailbox: grant.id,
                        read: *grant.read.as_bytes(),
                        object,
                        digest,
                    })
                    .await?;
                anyhow::ensure!(matches!(consumed, MailboxReplyV1::Consumed));
                receive.finish().await
            })
        },
    );
    tokio::time::timeout(Duration::from_secs(25), async {
        tokio::try_join!(server, sender)
    })
    .await??;
    client_owner.close().await?;
    server_owner.close().await?;
    Ok(())
}
