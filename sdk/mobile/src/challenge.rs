use crate::SigningRequest;
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginDomain {
    Novovm,
    LegacyNovochat,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceChallenge {
    pub grant_id: [u8; 32],
    pub revision: u64,
    pub finalized_height: u64,
    pub state_root: [u8; 32],
    pub session_binding: [u8; 32],
    pub nonce: [u8; 32],
    pub expires_at_ms: u64,
}

impl DeviceChallenge {
    /// Prepare only the proof-of-possession transcript. The relying service
    /// must validate the grant, authenticated session and its own one-time nonce.
    /// The grant ID includes the application, device and service scope.
    pub fn signing_request(&self, domain: LoginDomain) -> SigningRequest {
        let mut message = Vec::with_capacity(152);
        message.extend_from_slice(&self.grant_id);
        message.extend_from_slice(&self.revision.to_be_bytes());
        message.extend_from_slice(&self.finalized_height.to_be_bytes());
        message.extend_from_slice(&self.state_root);
        message.extend_from_slice(&self.session_binding);
        message.extend_from_slice(&self.nonce);
        message.extend_from_slice(&self.expires_at_ms.to_be_bytes());
        let context: &[u8] = match domain {
            LoginDomain::Novovm => b"NOVOVM/UCA/device-login/v1",
            LoginDomain::LegacyNovochat => b"NOVOCHAT/UCA/device-login/v1",
        };
        SigningRequest { context, message }
    }
}
