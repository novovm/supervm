//! Session admission reads fresh published state through the original node SDK.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use novovm_asas_plugin::UcaAuthorityConfigV1;
use novovm_network::product_overlay::{peer_id_from_mldsa65_public_key_v1, TransportIdentity};
use novovm_network::product_overlay::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES};
// Leave the network's clock margin inside the one-use challenge window.
// A faster return path must not depend on transit delay to make the signed
// expiry plausible. Neither the client skew bound nor a pending proof grows.
const LOGIN_WINDOW_MS: u64 =
    30_000 - novovm_network::product_overlay::PRODUCT_OVERLAY_CLOCK_SKEW_MS_V1;
use novovm_protocol::{
    asas_login::{application_id, LoginChallengeV1, LoginProofV1, CONTEXT},
    native_query::{ApplicationGrantViewV1, UcaIdentityIdV1},
    uca_application::ApplicationGrantSelectorV1,
};
use serde_json::json;
use std::{path::Path, time::Instant};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::timeout,
};

fn decode_login_bytes(text: &str, length: usize) -> Result<Vec<u8>> {
    ensure!(text.len() == length.div_ceil(3) * 4, "login field bound");
    let bytes = STANDARD.decode(text)?;
    ensure!(bytes.len() == length, "login field size");
    Ok(bytes)
}

pub(crate) fn key_ref(public: &[u8]) -> Result<[u8; 32]> {
    ensure!(public.len() == 1952, "ML-DSA device key required");
    novovm_adapter_api::uca_key_binding::derive_primary_key_ref_from_binding_v1(
        novovm_adapter_api::UcaKeyAlgo::Mldsa65,
        public,
    )
    .try_into()
    .map_err(|_| anyhow::anyhow!("device reference length"))
}
fn pinned(path: &Path, digest: &str, max: u64) -> Result<()> {
    ensure!(
        crate::transport_identity::pinned_file_digest(path, max)? == digest,
        "authority file changed"
    );
    Ok(())
}
struct Authority {
    child: Child,
    config: UcaAuthorityConfigV1,
    input: tokio::process::ChildStdin,
    output: BufReader<tokio::process::ChildStdout>,
    next: u64,
    chain_id: u64,
    genesis: [u8; 32],
    failed: bool,
    locator_protocol: Option<[u8; 32]>,
}
trait PublishedGrants: Send {
    fn locator(&self) -> Option<super::ObservationAuthority> {
        None
    }
    fn domain(&self) -> (u64, [u8; 32]);
    fn read<'a>(
        &'a mut self,
        selector: &'a ApplicationGrantSelectorV1,
        number: Option<&'a str>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ApplicationGrantViewV1>> + Send + 'a>,
    >;
}
impl PublishedGrants for Authority {
    fn domain(&self) -> (u64, [u8; 32]) {
        (self.chain_id, self.genesis)
    }
    fn read<'a>(
        &'a mut self,
        selector: &'a ApplicationGrantSelectorV1,
        number: Option<&'a str>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ApplicationGrantViewV1>> + Send + 'a>,
    > {
        Box::pin(self.observe(selector, number))
    }
}
// Borrow the pinned login pipe for local, read-only, certified device checks.
// No second identity, authority process, remote RPC or network listener.
struct SharedAuthority {
    pipe: Arc<tokio::sync::Mutex<Authority>>,
    domain: (u64, [u8; 32]),
    protocol: Option<[u8; 32]>,
}
impl SharedAuthority {
    fn new(authority: Authority) -> Self {
        Self {
            domain: authority.domain(),
            protocol: authority.locator_protocol,
            pipe: Arc::new(tokio::sync::Mutex::new(authority)),
        }
    }
}
// Give a short, busy login read time to finish without joining the FIFO
// ahead of the next login. No grant is reused or inferred from contention.
async fn idle_observer_pipe<T>(
    pipe: Arc<tokio::sync::Mutex<T>>,
) -> Result<tokio::sync::OwnedMutexGuard<T>> {
    timeout(Duration::from_secs(1), async move {
        let mut pause = Duration::from_millis(1);
        loop {
            if let Ok(owner) = pipe.clone().try_lock_owned() {
                return owner;
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(Duration::from_millis(32));
        }
    })
    .await
    .context("authority busy")
}

impl PublishedGrants for SharedAuthority {
    fn domain(&self) -> (u64, [u8; 32]) {
        self.domain
    }

    fn read<'a>(
        &'a mut self,
        selector: &'a ApplicationGrantSelectorV1,
        number: Option<&'a str>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ApplicationGrantViewV1>> + Send + 'a>,
    > {
        Box::pin(async move { self.pipe.lock().await.observe(selector, number).await })
    }

    fn locator(&self) -> Option<super::ObservationAuthority> {
        let protocol = self.protocol?;
        let pipe = self.pipe.clone();
        let pins = (self.domain.0, self.domain.1, protocol);
        let check: Arc<novovm_network::discovery_control::UcaLocatorAuthorityV2> = Arc::new(
            move |position, key| {
                let pipe = pipe.clone();
                Box::pin(async move {
                    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
                    // Login owns priority. Never enqueue behind a business read.
                    let mut owner = idle_observer_pipe(pipe).await?;
                    // Finish a started exchange even if the probe caller times out.
                    // The single pipe stays locked until the reply is drained or
                    // retired. A dropped caller can never use a late grant.
                    tokio::spawn(async move {
                        owner.ensure_live().await?;
                        ensure!(
                            owner.locator_protocol == Some(protocol)
                                && owner.domain() == (pins.0, pins.1),
                            "observer authority unavailable"
                        );
                        let id = owner
                            .next
                            .checked_add(1)
                            .context("authority sequence exhausted")?;
                        let mut request = serde_json::to_vec(&json!({
                            "id":id, "locator_position":position, "device_key":URL_SAFE_NO_PAD.encode(key)
                        }))?;
                        request.push(b'\n');
                        ensure!(request.len() <= 4096, "observer request bound");
                        owner.next = id;
                        // A cancelled partial request must never be reused by login.
                        owner.failed = true;
                        timeout(Duration::from_secs(1), async {
                            owner.input.write_all(&request).await?;
                            owner.input.flush().await
                        }).await.context("observer write deadline")??;
                        // The authority announces readiness before warming its last proof.
                        // The owner's first lookup runs before accepting observers. Give
                        // it the existing numbered-login budget, without extending probes.
                        let seconds = if id == 1 { 30 } else { 1 };
                        let reply = owner.read(Duration::from_secs(seconds)).await?;
                        ensure!(reply["id"].as_u64() == Some(id), "observer reply mismatch");
                        let permitted = reply["locator_permitted"]
                            .as_bool()
                            .context("missing locator result")?;
                        owner.failed = false;
                        ensure!(permitted, "observer grant unavailable");
                        Ok(())
                    })
                    .await
                    .context("observer authority task")?
                })
            },
        );
        Some((pins, check))
    }
}

impl Authority {
    async fn start(config: &UcaAuthorityConfigV1) -> Result<Self> {
        pinned(
            &config.executable,
            &config.executable_sha256,
            1024 * 1024 * 1024,
        )?;
        pinned(&config.config, &config.config_sha256, 4 * 1024 * 1024)?;
        let mut command = Command::new(&config.executable);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW, keep private IPC
        command
            .arg(&config.config)
            .arg("--asas-authority")
            .arg(&config.config_sha256)
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(if std::env::var_os("NOVOVM_ASAS_TIMING_UNTIL").is_some() {
                std::process::Stdio::inherit()
            } else {
                std::process::Stdio::null()
            })
            .kill_on_drop(true);
        for name in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "LOCALAPPDATA",
            "XDG_STATE_HOME",
            "NOVOVM_ASAS_TIMING_UNTIL",
            "NOVOVM_ASAS_TIMING_DIRECTORY",
            "SystemRoot",
            "TEMP",
            "TMP",
            "LANG",
        ] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        let mut child = command.spawn()?;
        let input = child.stdin.take().context("authority pipe")?;
        let output = BufReader::new(child.stdout.take().context("authority output")?);
        let mut owner = Self {
            child,
            config: config.clone(),
            input,
            output,
            next: 0,
            chain_id: 0,
            genesis: [0; 32],
            failed: false,
            locator_protocol: None,
        };
        let hello = owner.read(Duration::from_secs(10)).await?;
        ensure!(
            hello["version"] == 1 && hello["role"] == "asas-published-authority",
            "native authority contract"
        );
        if let Some(protocol) = hello.get("locator_protocol") {
            owner.locator_protocol = Some(serde_json::from_value(protocol.clone())?);
        }
        owner.chain_id = hello["chain_id"].as_u64().context("authority chain")?;
        owner.genesis = serde_json::from_value(hello["genesis"].clone())?;
        ensure!(
            owner.chain_id > 0 && owner.genesis != [0; 32],
            "authority domain missing"
        );
        Ok(owner)
    }
    async fn read(&mut self, deadline: Duration) -> Result<Value> {
        timeout(deadline, async {
            let mut bytes = Vec::new();
            (&mut self.output)
                .take(8193)
                .read_until(b'\n', &mut bytes)
                .await?;
            ensure!(
                bytes.len() <= 8192 && bytes.last() == Some(&b'\n'),
                "authority response bound"
            );
            Ok(serde_json::from_slice(&bytes)?)
        })
        .await
        .context("authority deadline")?
    }
    async fn ensure_live(&mut self) -> Result<()> {
        if self.failed || self.child.try_wait()?.is_some() {
            self.failed = true;
            // A timed-out or partial response cannot be matched to a later query.
            // Retire that pipe before starting a pinned child for this new read.
            if self.child.try_wait()?.is_none() {
                timeout(Duration::from_secs(2), self.child.kill()).await??;
            }
            let replacement = Self::start(&self.config).await?;
            ensure!(
                replacement.domain() == self.domain(),
                "restarted authority changed original chain domain"
            );
            ensure!(
                replacement.locator_protocol == self.locator_protocol,
                "restarted authority changed locator protocol"
            );
            *self = replacement;
            timing("authority", "pipe", "restored");
        }
        Ok(())
    }
    async fn observe(
        &mut self,
        selector: &ApplicationGrantSelectorV1,
        number: Option<&str>,
    ) -> Result<ApplicationGrantViewV1> {
        self.ensure_live().await?;
        // Cancellation before the reply is matched must retire this pipe too.
        self.failed = true;
        let result = async {
            self.next = self
                .next
                .checked_add(1)
                .context("authority sequence exhausted")?;
            let mut request = json!({"id":self.next,"selector":selector});
            if let Some(number) = number {
                request["uca_number"] = json!(number);
            }
            let bytes = serde_json::to_vec(&request)?;
            self.input.write_all(&bytes).await?;
            self.input.write_all(b"\n").await?;
            self.input.flush().await?;
            let reply = self
                // The unnumbered child can spend 9s reading and 5s closing
                // its carrier owner. Leave time to flush the bounded response.
                .read(Duration::from_secs(if number.is_some() { 30 } else { 16 }))
                .await?;
            ensure!(
                reply["id"].as_u64() == Some(self.next),
                "authority response identity mismatch"
            );
            Ok::<_, anyhow::Error>(reply)
        }
        .await;
        self.failed = result.is_err();
        if self.failed {
            timing("authority", "pipe", "retired");
        }
        let reply = result?;
        // The one-use request id was checked above. Only this exact negative
        // response from the pinned authority is retryable, never an empty view.
        if reply == json!({"id":self.next,"error":"authority_state_syncing"}) {
            return Err(crate::asas_sync::AuthoritySyncing.into());
        }
        ensure!(
            reply.get("error").is_none(),
            "published authority unavailable"
        );
        Ok(serde_json::from_value(reply["result"].clone())?)
    }
}
type Binding = (String, [u8; 16]);
struct Pending {
    public_key: Vec<u8>,
    challenge: LoginChallengeV1,
    number: Option<String>,
    peer: AuthenticatedApplicationPeerV1,
    until: Instant,
}
struct Session {
    challenge: LoginChallengeV1,
    number: Option<String>,
    peer: AuthenticatedApplicationPeerV1,
    // The signed challenge remains the original authorization evidence.
    // The authenticated transport for this subscription is always peer.
    public_key: Vec<u8>,
}
pub(super) struct LoginGate {
    authority: Box<dyn PublishedGrants>,
    identity: TransportIdentity,
    pending: BTreeMap<Binding, Pending>,
    sessions: BTreeMap<Binding, Session>,
}
impl LoginGate {
    /// Only the route owner can supply a previously subscribed carrier.
    /// The UDP handshake has already verified possession of the same device
    /// key. Recheck the live grant once, without replaying a signed challenge.
    pub(super) async fn resume_native(
        &mut self,
        peer: &AuthenticatedApplicationPeerV1,
        carrier: &AuthenticatedApplicationPeerV1,
        channels: [u8; 32],
    ) -> Result<Value> {
        self.sessions.retain(|_, s| s.peer.is_current());
        self.pending
            .retain(|_, p| p.peer.is_current() && Instant::now() < p.until);
        let binding = (peer.id().to_owned(), peer.session_id());
        ensure!(
            peer.native_continuation(carrier)? == channels
                && !self.pending.contains_key(&binding)
                && !self.sessions.contains_key(&binding)
                && self.pending.len() + self.sessions.len() < 64,
            "invalid native continuation"
        );
        let source = self
            .sessions
            .get(&(carrier.id().to_owned(), carrier.session_id()))
            .context("carrier not authenticated")?;
        let proof = &source.challenge;
        let selector = &proof.selector;
        ensure!(
            proof.session == carrier.session_id()
                && peer.native_continuation(&source.peer)? == channels
                && peer.authenticates_mldsa65_key(&source.public_key)
                && selector.device == key_ref(&source.public_key)?
                && selector.service == key_ref(self.identity.public_key())?
                && selector.application == application_id()
                && (selector.chain_id, selector.genesis) == self.authority.domain(),
            "continuation identity changed"
        );
        let view = self
            .authority
            .read(selector, source.number.as_deref())
            .await?;
        ensure!(
            view.permits_device_at_observed_height(selector, proof.revision)
                && carrier.is_current()
                && peer.native_continuation(&source.peer)? == channels,
            "continuation grant revoked or channel retired"
        );
        let result = Self::authenticated(proof, source.number.as_deref());
        let session = Session {
            challenge: proof.clone(),
            number: source.number.clone(),
            public_key: source.public_key.clone(),
            peer: peer.clone(),
        };
        self.sessions.insert(binding, session);
        Ok(result)
    }

    pub(super) fn locator(&self) -> Option<super::ObservationAuthority> {
        self.authority.locator()
    }
    fn authenticated(challenge: &LoginChallengeV1, number: Option<&str>) -> Value {
        let mut response = json!({"version":1,"status":"authenticated","identity":challenge.selector.identity,
            "revision":challenge.revision.to_string(),"service":challenge.selector.service,"device":challenge.selector.device});
        if let Some(number) = number {
            response["uca_number"] = json!(number);
        }
        response
    }
    pub(super) fn current_device(
        &self,
        peer: &AuthenticatedApplicationPeerV1,
    ) -> Option<(&str, &[u8])> {
        let session = self
            .sessions
            .get(&(peer.id().to_owned(), peer.session_id()))?;
        if !session.peer.is_current() || !peer.authenticates_mldsa65_key(&session.public_key) {
            return None;
        }
        Some((session.number.as_deref()?, &session.public_key))
    }
    pub(super) fn status(&self, peer: &AuthenticatedApplicationPeerV1) -> Value {
        match self
            .sessions
            .get(&(peer.id().to_owned(), peer.session_id()))
        {
            Some(session) => Self::authenticated(&session.challenge, session.number.as_deref()),
            None => json!({"version":1,"status":"login_required"}),
        }
    }
    pub(super) async fn start(
        config: &UcaAuthorityConfigV1,
        identity: TransportIdentity,
    ) -> Result<Self> {
        Ok(Self {
            authority: Box::new(SharedAuthority::new(Authority::start(config).await?)),
            identity,
            pending: BTreeMap::new(),
            sessions: BTreeMap::new(),
        })
    }
    pub(super) async fn request(
        &mut self,
        peer: &AuthenticatedApplicationPeerV1,
        operation: &str,
        input: &Value,
    ) -> Result<Option<Value>> {
        let now = Instant::now();
        self.pending
            .retain(|_, entry| entry.peer.is_current() && now < entry.until);
        self.sessions.retain(|_, entry| entry.peer.is_current());
        let binding = (peer.id().to_owned(), peer.session_id());
        let attach = cfg!(all(
            feature = "virtual-nic",
            windows,
            target_arch = "x86_64"
        )) && operation == "network_attach";
        if operation == "login_begin" || attach {
            if attach {
                ensure!(
                    peer.authenticated_udp_source().is_none()
                        && !self.pending.contains_key(&binding)
                        && !self.sessions.contains_key(&binding)
                        && input.get("carrierDevice").is_none(),
                    "invalid NIC phase"
                );
            }
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Begin {
                identity: UcaIdentityIdV1,
                public_key: Vec<u8>,
                uca_number: Option<String>,
            }
            let mut fields = input.clone();
            if let Some(reference) = fields
                .as_object_mut()
                .and_then(|v| v.remove("carrierDevice"))
            {
                ensure!(
                    peer.authenticated_udp_source().is_some() && fields.get("public_key").is_none(),
                    "invalid handoff key reference"
                );
                let device: [u8; 32] = serde_json::from_value(reference)?;
                let source = self
                    .sessions
                    .values()
                    .find(|s| {
                        s.peer.is_current()
                            && s.peer.authenticated_udp_source().is_none()
                            && s.peer.id() == peer.id()
                            && s.peer.session_id() != peer.session_id()
                            && s.challenge.selector.device == device
                            && s.number.as_deref() == fields["uca_number"].as_str()
                            && fields["identity"] == json!(s.challenge.selector.identity)
                    })
                    .context("missing live carrier device")?;
                ensure!(
                    peer.authenticates_mldsa65_key(&source.public_key)
                        && key_ref(&source.public_key)? == device,
                    "handoff device mismatch"
                );
                fields["public_key"] = json!(source.public_key);
            }
            if let Some(text) = fields["public_key"].as_str() {
                fields["public_key"] = json!(decode_login_bytes(text, MLDSA65_PUBLIC_KEY_BYTES)?);
            }
            let begin: Begin = serde_json::from_value(fields)?;
            let number = begin
                .uca_number
                .as_deref()
                .context("numeric UCA required")?;
            novovm_protocol::uca_number::parse_identity_number(number)?;
            ensure!(
                peer_id_from_mldsa65_public_key_v1(&begin.public_key) == peer.id(),
                "device differs from authenticated peer"
            );
            self.pending.remove(&binding);
            self.sessions.remove(&binding);
            ensure!(
                self.pending.len() + self.sessions.len() < 64,
                "ASAS login capacity"
            );
            let (chain_id, genesis) = self.authority.domain();
            let selector = ApplicationGrantSelectorV1 {
                chain_id,
                genesis,
                identity: begin.identity,
                application: application_id(),
                service: key_ref(self.identity.public_key())?,
                device: key_ref(&begin.public_key)?,
            };
            let view = self
                .authority
                .read(&selector, begin.uca_number.as_deref())
                .await?;
            ensure!(
                view.permits_device_at_observed_height(&selector, view.revision),
                "current UCA application permission required"
            );
            // Only the transport-bound, currently authorized device can open
            // the lane. No challenge, session, registration or task is created.
            #[cfg(all(feature = "virtual-nic", windows, target_arch = "x86_64"))]
            if attach {
                peer.authorize_local_nic(&begin.public_key)?;
                return Ok(Some(json!({"networkAttached":1})));
            }
            let challenge = LoginChallengeV1 {
                version: 1,
                selector,
                revision: view.revision,
                session: peer.session_id(),
                nonce: rand::random(),
                expires_at_ms: novovm_network::product_rendezvous_daemon::now_ms()?
                    .checked_add(LOGIN_WINDOW_MS)
                    .context("login clock")?,
            };
            self.pending.insert(
                binding,
                Pending {
                    public_key: begin.public_key,
                    challenge: challenge.clone(),
                    number: begin.uca_number,
                    peer: peer.clone(),
                    until: Instant::now() + Duration::from_millis(LOGIN_WINDOW_MS),
                },
            );
            return Ok(Some(serde_json::to_value(challenge)?));
        }
        if operation == "login_complete" {
            // Consume BEFORE checking or awaiting: even an invalid proof is one-use.
            let pending = self
                .pending
                .remove(&binding)
                .context("fresh login challenge required")?;
            // The one-use pending record already owns the exact challenge
            // and transport-bound key. Only the signature has to cross again.
            let proof: LoginProofV1 = if let Some(text) = input["signature64"].as_str() {
                ensure!(
                    input.as_object().is_some_and(|v| v.len() == 1),
                    "mixed login proof"
                );
                LoginProofV1 {
                    challenge: pending.challenge.clone(),
                    public_key: pending.public_key,
                    signature: decode_login_bytes(text, MLDSA65_SIGNATURE_BYTES)?,
                }
            } else {
                serde_json::from_value(input.clone())?
            };
            ensure!(
                proof.challenge == pending.challenge
                    && peer.is_current()
                    && Instant::now() < pending.until
                    && novovm_network::product_rendezvous_daemon::now_ms()?
                        < proof.challenge.expires_at_ms
                    && peer_id_from_mldsa65_public_key_v1(&proof.public_key) == peer.id()
                    && key_ref(&proof.public_key)? == proof.challenge.selector.device,
                "login proof binding mismatch"
            );
            self.identity.verify(
                &proof.public_key,
                &proof
                    .challenge
                    .signing_bytes()
                    .map_err(anyhow::Error::msg)?,
                CONTEXT,
                &proof.signature,
            )?;
            let view = self
                .authority
                .read(&proof.challenge.selector, pending.number.as_deref())
                .await?;
            ensure!(
                view.permits_device_at_observed_height(
                    &proof.challenge.selector,
                    proof.challenge.revision
                ) && peer.is_current(),
                "login grant changed"
            );
            let response = Self::authenticated(&proof.challenge, pending.number.as_deref());
            self.sessions.insert(
                binding,
                Session {
                    challenge: proof.challenge,
                    number: pending.number,
                    peer: peer.clone(),
                    public_key: proof.public_key,
                },
            );
            return Ok(Some(response));
        }
        let session = self.sessions.get(&binding).context("UCA login required")?;
        let challenge = session.challenge.clone();
        let observed = self
            .authority
            .read(&challenge.selector, session.number.as_deref())
            .await;
        let checked = observed.and_then(|view| {
            ensure!(
                view.permits_device_at_observed_height(&challenge.selector, challenge.revision)
                    && peer.is_current(),
                "UCA login revoked or superseded"
            );
            Ok(())
        });
        if checked.is_err() {
            self.sessions.remove(&binding);
        }
        checked?;
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
