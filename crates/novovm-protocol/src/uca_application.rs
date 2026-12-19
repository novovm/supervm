//! Purpose-bound ML-DSA application authority, not asset permission or a login.
//! Encoding does not admit a transaction or establish a trusted state root.
use crate::{
    native_query::UcaIdentityIdV1,
    uca_spend::{MLDSA65_PUBLIC_KEY_BYTES, MLDSA65_SIGNATURE_BYTES},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use thiserror::Error;

mod receipt;
pub use receipt::ApplicationGrantReceiptV1;

pub const APPLICATION_CONTEXT_V1: &[u8] = b"NOVOVM/UCA/application-authority/v1";
pub const MAX_COMMAND_WINDOW: u64 = 256;
/// Wire value for a device grant with no user-selected cutoff. The node only
/// admits this value under the activated persistent-device-grant rules.
pub const APPLICATION_GRANT_NO_EXPIRY: u64 = 0;
const MAGIC: &[u8; 6] = b"NUAP\x01\x41";
const MAX_INTENT_BYTES: usize = 512;
const MAX_SIGNED_BYTES: usize =
    6 + 2 + MAX_INTENT_BYTES + MLDSA65_PUBLIC_KEY_BYTES + MLDSA65_SIGNATURE_BYTES;

pub fn application_grant_allows_height(expires_at_height: u64, height: u64) -> bool {
    expires_at_height == APPLICATION_GRANT_NO_EXPIRY || height < expires_at_height
}

pub fn novochat_application_id_v1() -> [u8; 32] {
    Sha256::digest(b"NOVOVM/NOVOCHAT/application/v1\0").into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplicationGrantSelectorV1 {
    pub chain_id: u64,
    pub genesis: [u8; 32],
    pub identity: UcaIdentityIdV1,
    pub application: [u8; 32],
    /// Reference to the selected A service's authenticated ML-DSA key.
    pub service: [u8; 32],
    /// Reference to B's application-purpose ML-DSA key, not its UCA root key.
    pub device: [u8; 32],
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("invalid UCA application authority encoding or bounds")]
pub struct ApplicationEncodingError;
type Result<T> = std::result::Result<T, ApplicationEncodingError>;

fn novonet_application_id_v1() -> [u8; 32] {
    Sha256::digest(b"NOVOVM/NOVONET/application/v1\0").into()
}

fn novonet_self_service_id_v1() -> [u8; 32] {
    Sha256::digest(b"NOVOVM/NOVONET/self-authorized-device/v1\0").into()
}

fn novochat_self_service_id_v1() -> [u8; 32] {
    Sha256::digest(b"NOVOVM/NOVOCHAT/self-authorized-device/v1\0").into()
}

impl ApplicationGrantSelectorV1 {
    pub fn novonet_self_device(
        chain_id: u64,
        genesis: [u8; 32],
        identity: UcaIdentityIdV1,
        device_public_key: &[u8],
    ) -> Self {
        Self {
            chain_id,
            genesis,
            identity,
            application: novonet_application_id_v1(),
            service: novonet_self_service_id_v1(),
            device: Sha256::digest(device_public_key).into(),
        }
    }

    pub fn is_novonet_self_device(&self) -> bool {
        self.application == novonet_application_id_v1()
            && self.service == novonet_self_service_id_v1()
    }

    pub fn novochat_self_device(
        chain_id: u64,
        genesis: [u8; 32],
        identity: UcaIdentityIdV1,
        device_public_key: &[u8],
    ) -> Self {
        Self {
            chain_id,
            genesis,
            identity,
            application: novochat_application_id_v1(),
            service: novochat_self_service_id_v1(),
            device: Sha256::digest(device_public_key).into(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.chain_id == 0
            || self.genesis == [0; 32]
            || self.application == [0; 32]
            || self.service == [0; 32]
            || self.device == [0; 32]
        {
            return Err(ApplicationEncodingError);
        }
        Ok(())
    }
    pub fn grant_id(&self) -> Result<[u8; 32]> {
        Ok(Sha256::digest(self.grant_id_bytes()?).into())
    }

    /// Canonical, domain-separated input for the execution runtime.
    pub fn grant_id_bytes(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut bytes = b"NOVOVM/UCA/application-grant-id/v1\0".to_vec();
        bytes.extend(postcard::to_allocvec(self).map_err(|_| ApplicationEncodingError)?);
        Ok(bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApplicationGrantActionV1 {
    Authorize {
        not_before_height: u64,
        expires_at_height: u64,
    },
    Revoke,
    ReplaceDevice {
        new_device: [u8; 32],
        new_device_expected_revision: u64,
        not_before_height: u64,
        expires_at_height: u64,
    },
    /// One root signature replaces both owner-authorized phone grants. The
    /// primary selector must be the NOVONET self-device scope.
    ReplacePhoneDevice {
        new_device: [u8; 32],
        new_device_expected_revision: u64,
        old_chat_expected_revision: u64,
        new_chat_expected_revision: u64,
        not_before_height: u64,
        expires_at_height: u64,
    },
}

impl ApplicationGrantActionV1 {
    pub fn is_device_replacement(&self) -> bool {
        matches!(
            self,
            Self::ReplaceDevice { .. } | Self::ReplacePhoneDevice { .. }
        )
    }

    pub fn is_phone_replacement(&self) -> bool {
        matches!(self, Self::ReplacePhoneDevice { .. })
    }

    pub fn creates_grant_without_expiry(&self) -> bool {
        matches!(
            self,
            Self::Authorize {
                expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
                ..
            } | Self::ReplaceDevice {
                expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
                ..
            } | Self::ReplacePhoneDevice {
                expires_at_height: APPLICATION_GRANT_NO_EXPIRY,
                ..
            }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplicationGrantIntentV1 {
    pub selector: ApplicationGrantSelectorV1,
    pub issuer_key_ref: [u8; 32],
    /// Compare-and-swap against the current record, including revoked tombstones.
    pub expected_revision: u64,
    pub valid_from_height: u64,
    pub valid_until_height: u64,
    pub action: ApplicationGrantActionV1,
}
impl ApplicationGrantIntentV1 {
    /// Effects of the primary scope. Prefer `state_effects` when applying a command.
    pub fn replacement_effects(&self) -> Option<[Self; 2]> {
        let (new_device, next_revision, not_before_height, expires_at_height) = match self.action {
            ApplicationGrantActionV1::ReplaceDevice {
                new_device,
                new_device_expected_revision,
                not_before_height,
                expires_at_height,
            }
            | ApplicationGrantActionV1::ReplacePhoneDevice {
                new_device,
                new_device_expected_revision,
                not_before_height,
                expires_at_height,
                ..
            } => (
                new_device,
                new_device_expected_revision,
                not_before_height,
                expires_at_height,
            ),
            _ => return None,
        };
        let mut revoke = self.clone();
        revoke.action = ApplicationGrantActionV1::Revoke;
        let mut authorize = self.clone();
        authorize.selector.device = new_device;
        authorize.expected_revision = next_revision;
        authorize.action = ApplicationGrantActionV1::Authorize {
            not_before_height,
            expires_at_height,
        };
        Some([revoke, authorize])
    }

    /// Ordered changes committed by the same signed row. The first effect
    /// retains the primary selector and its existing receipt semantics.
    pub fn state_effects(&self) -> impl Iterator<Item = Cow<'_, Self>> {
        let Some([old, new]) = self.replacement_effects() else {
            return std::iter::once(Cow::Borrowed(self))
                .chain(None)
                .chain(None.into_iter().flatten());
        };
        let chat = if let ApplicationGrantActionV1::ReplacePhoneDevice {
            old_chat_expected_revision,
            new_chat_expected_revision,
            ..
        } = self.action
        {
            let mut chat_old = old.clone();
            let mut chat_new = new.clone();
            for selector in [&mut chat_old.selector, &mut chat_new.selector] {
                selector.application = novochat_application_id_v1();
                selector.service = novochat_self_service_id_v1();
            }
            chat_old.expected_revision = old_chat_expected_revision;
            chat_new.expected_revision = new_chat_expected_revision;
            Some([Cow::Owned(chat_old), Cow::Owned(chat_new)])
        } else {
            None
        };
        std::iter::once(Cow::Owned(old))
            .chain(Some(Cow::Owned(new)))
            .chain(chat.into_iter().flatten())
    }

    /// Creates one signed command covering both device revisions and the
    /// replacement's validity window. Existing action discriminants are stable.
    pub fn into_device_replacement(
        mut self,
        new_device: [u8; 32],
        new_device_expected_revision: u64,
    ) -> Result<Self> {
        let ApplicationGrantActionV1::Authorize {
            not_before_height,
            expires_at_height,
        } = self.action
        else {
            return Err(ApplicationEncodingError);
        };
        self.action = ApplicationGrantActionV1::ReplaceDevice {
            new_device,
            new_device_expected_revision,
            not_before_height,
            expires_at_height,
        };
        self.validate()?;
        Ok(self)
    }

    pub fn into_phone_replacement(
        mut self,
        new_device: [u8; 32],
        new_device_expected_revision: u64,
        old_chat_expected_revision: u64,
        new_chat_expected_revision: u64,
    ) -> Result<Self> {
        let ApplicationGrantActionV1::Authorize {
            not_before_height,
            expires_at_height,
        } = self.action
        else {
            return Err(ApplicationEncodingError);
        };
        self.action = ApplicationGrantActionV1::ReplacePhoneDevice {
            new_device,
            new_device_expected_revision,
            old_chat_expected_revision,
            new_chat_expected_revision,
            not_before_height,
            expires_at_height,
        };
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<()> {
        self.selector.validate()?;
        if self.issuer_key_ref == [0; 32]
            || self.expected_revision == u64::MAX
            || self.valid_until_height <= self.valid_from_height
            || self.valid_until_height - self.valid_from_height > MAX_COMMAND_WINDOW
        {
            return Err(ApplicationEncodingError);
        }
        if let ApplicationGrantActionV1::Authorize {
            not_before_height,
            expires_at_height,
        } = self.action
        {
            if self.expected_revision == u64::MAX - 1
                || not_before_height < self.valid_from_height
                || !application_grant_allows_height(expires_at_height, not_before_height)
            {
                return Err(ApplicationEncodingError);
            }
        }
        if let ApplicationGrantActionV1::ReplaceDevice {
            new_device,
            new_device_expected_revision,
            not_before_height,
            expires_at_height,
        }
        | ApplicationGrantActionV1::ReplacePhoneDevice {
            new_device,
            new_device_expected_revision,
            not_before_height,
            expires_at_height,
            ..
        } = self.action
        {
            if self.expected_revision == 0
                || self.selector.device == self.issuer_key_ref
                || new_device == [0; 32]
                || new_device == self.selector.device
                || new_device == self.issuer_key_ref
                || new_device_expected_revision >= u64::MAX - 1
                || not_before_height < self.valid_from_height
                || !application_grant_allows_height(expires_at_height, not_before_height)
            {
                return Err(ApplicationEncodingError);
            }
        }
        if let ApplicationGrantActionV1::ReplacePhoneDevice {
            old_chat_expected_revision,
            new_chat_expected_revision,
            ..
        } = self.action
        {
            if self.selector.application != novonet_application_id_v1()
                || self.selector.service != novonet_self_service_id_v1()
                || old_chat_expected_revision == 0
                || old_chat_expected_revision == u64::MAX
                || new_chat_expected_revision >= u64::MAX - 1
            {
                return Err(ApplicationEncodingError);
            }
        }
        Ok(())
    }
    fn encoded(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let bytes = postcard::to_allocvec(self).map_err(|_| ApplicationEncodingError)?;
        if bytes.len() > MAX_INTENT_BYTES {
            return Err(ApplicationEncodingError);
        }
        Ok(bytes)
    }
    pub fn signing_bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&self.encoded()?);
        Ok(bytes)
    }

    pub fn command_id(&self) -> Result<[u8; 32]> {
        Ok(Sha256::digest(self.command_id_bytes()?).into())
    }

    /// Includes the signing domain as well as the command domain.
    pub fn command_id_bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = b"novovm/uca/application-command/v1\0".to_vec();
        bytes.extend(self.signing_bytes()?);
        Ok(bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedApplicationGrantV1 {
    pub intent: ApplicationGrantIntentV1,
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
}
impl SignedApplicationGrantV1 {
    pub fn validate(&self) -> Result<()> {
        self.intent.validate()?;
        if self.public_key.len() != MLDSA65_PUBLIC_KEY_BYTES
            || self.signature.len() != MLDSA65_SIGNATURE_BYTES
        {
            return Err(ApplicationEncodingError);
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let intent = self.intent.encoded()?;
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&(intent.len() as u16).to_be_bytes());
        bytes.extend_from_slice(&intent);
        bytes.extend_from_slice(&self.public_key);
        bytes.extend_from_slice(&self.signature);
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 8 || bytes.len() > MAX_SIGNED_BYTES || !bytes.starts_with(MAGIC) {
            return Err(ApplicationEncodingError);
        }
        let count = usize::from(u16::from_be_bytes([bytes[6], bytes[7]]));
        if count == 0
            || count > MAX_INTENT_BYTES
            || bytes.len() != 8 + count + MLDSA65_PUBLIC_KEY_BYTES + MLDSA65_SIGNATURE_BYTES
        {
            return Err(ApplicationEncodingError);
        }
        let (intent, tail): (ApplicationGrantIntentV1, _) =
            postcard::take_from_bytes(&bytes[8..8 + count])
                .map_err(|_| ApplicationEncodingError)?;
        if !tail.is_empty() || intent.encoded()? != bytes[8..8 + count] {
            return Err(ApplicationEncodingError);
        }
        let public_end = 8 + count + MLDSA65_PUBLIC_KEY_BYTES;
        let signed = Self {
            intent,
            public_key: bytes[8 + count..public_end].to_vec(),
            signature: bytes[public_end..].to_vec(),
        };
        signed.validate()?;
        Ok(signed)
    }
}

#[cfg(test)]
mod tests;
