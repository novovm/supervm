use fips204::{
    ml_dsa_65,
    traits::{SerDes, Signer, Verifier},
};
use sha3::{Digest, Sha3_512};
use zeroize::{Zeroize, Zeroizing};

pub type Hash = [u8; 32];
pub type Commitment = [u8; 64];
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub(crate) const BALANCE_DOMAIN: &[u8] = b"NOVOVM/research/nov-account/balance/v1\0";
const SIGN_DOMAIN: &[u8] = b"NOVOVM/research/nov-account/spend/v1";
const STATE_DOMAIN: &[u8] = b"NOVOVM/research/nov-account/parent/v1";
pub(crate) const CONTROL_DOMAIN: &[u8] = b"NOVOVM/research/nov-account/control/v1";
const EFFECT_DOMAIN: &[u8] = b"NOVOVM/research/nov-account/effect/v1";
const TX_MAGIC: &[u8; 8] = b"NOVACT01";
const MAX_PROOF_BYTES: usize = 16 * 1024 * 1024;
pub const OUTPUTS: usize = 3;

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::getrandom(&mut bytes).map_err(|_| "secure randomness unavailable")?;
    Ok(bytes)
}

pub fn new_payment_alias() -> Result<[u8; 20]> {
    // Rejection sampling avoids bias. Provisioning also enforces uniqueness.
    let mut alias = [0; 20];
    for digit in &mut alias {
        loop {
            let [byte] = random()?;
            if byte < 250 {
                *digit = b'0' + byte % 10;
                break;
            }
        }
    }
    Ok(alias)
}

pub(crate) fn digest(domain: &[u8], parts: &[&[u8]]) -> Commitment {
    let mut h = Sha3_512::new();
    h.update(domain);
    for part in parts {
        h.update(part);
    }
    h.finalize().into()
}

pub struct Opening {
    pub amount: u128,
    salt: Hash,
}

impl Opening {
    pub fn new(amount: u128) -> Result<Self> {
        let salt = random()?;
        if salt == [0; 32] {
            return Err("invalid balance randomness".into());
        }
        Ok(Self { amount, salt })
    }

    pub(crate) fn salt(&self) -> &Hash {
        &self.salt
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.amount.zeroize();
        self.salt.zeroize();
    }
}

#[derive(Clone)]
pub struct State {
    pub chain: u64,
    pub genesis: Hash,
    pub account: Hash,
    pub alias: [u8; 20],
    pub balance: Commitment,
    pub version: u64,
    pub nonce: u64,
    pub epoch: u64,
    pub active: bool,
    pub key: [u8; ml_dsa_65::PK_LEN],
    pub change_owner: Hash,
    pub vault_owner: Hash,
    pub fee_policy: crate::nov_b2_relation::FeePolicy,
}

impl State {
    pub fn opening_commitment(&self, version: u64, opening: &Opening) -> Commitment {
        digest(
            BALANCE_DOMAIN,
            &[
                &self.chain.to_be_bytes(),
                &self.genesis,
                &self.account,
                &version.to_be_bytes(),
                &opening.amount.to_be_bytes(),
                &opening.salt,
            ],
        )
    }

    pub fn parent(&self) -> Commitment {
        digest(STATE_DOMAIN, &[&self.encode()])
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.chain == 0
            || self.genesis == [0; 32]
            || self.account == [0; 32]
            || !self.alias.iter().all(u8::is_ascii_digit)
            || self.epoch == 0
            || self.balance == [0; 64]
            || self.change_owner == [0; 32]
            || self.vault_owner == [0; 32]
            || self.change_owner == self.vault_owner
            || self.fee_policy.rate_bps > 10_000
            || self.fee_policy.minimum > self.fee_policy.maximum
        {
            return Err("invalid account state".into());
        }
        ml_dsa_65::PublicKey::try_from_bytes(self.key)?;
        Ok(())
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let fee = &self.fee_policy;
        [
            &self.chain.to_be_bytes()[..],
            &self.genesis,
            &self.account,
            &self.alias,
            &self.balance,
            &self.version.to_be_bytes(),
            &self.nonce.to_be_bytes(),
            &self.epoch.to_be_bytes(),
            &[u8::from(self.active)],
            &self.key,
            &self.change_owner,
            &self.vault_owner,
            &fee.rate_bps.to_be_bytes(),
            &[u8::from(fee.round_up)],
            &fee.minimum.to_be_bytes(),
            &fee.maximum.to_be_bytes(),
        ]
        .concat()
    }

    pub(crate) fn decode(mut input: &[u8]) -> Result<Self> {
        let state = Self {
            chain: take_u64(&mut input)?,
            genesis: take(&mut input)?,
            account: take(&mut input)?,
            alias: take(&mut input)?,
            balance: take(&mut input)?,
            version: take_u64(&mut input)?,
            nonce: take_u64(&mut input)?,
            epoch: take_u64(&mut input)?,
            active: take_bool(&mut input)?,
            key: take(&mut input)?,
            change_owner: take(&mut input)?,
            vault_owner: take(&mut input)?,
            fee_policy: crate::nov_b2_relation::FeePolicy {
                rate_bps: u16::from_be_bytes(take(&mut input)?),
                round_up: take_bool(&mut input)?,
                minimum: u128::from_be_bytes(take(&mut input)?),
                maximum: u128::from_be_bytes(take(&mut input)?),
            },
        };
        if !input.is_empty() {
            return Err("trailing account state data".into());
        }
        state.validate()?;
        Ok(state)
    }
}

#[derive(Clone)]
pub struct Output {
    pub commitment: Hash,
    pub envelope: crate::recovery::Envelope,
}

#[derive(Clone)]
pub struct Payment {
    pub alias: [u8; 20],
    pub parent: Commitment,
    pub version: u64,
    pub nonce: u64,
    pub epoch: u64,
    pub old: Commitment,
    pub new: Commitment,
    pub outputs: [Output; OUTPUTS],
    pub signature: [u8; ml_dsa_65::SIG_LEN],
    pub proof: Vec<u8>,
}

impl Payment {
    fn body(&self) -> Vec<u8> {
        let mut bytes = TX_MAGIC.to_vec();
        bytes.extend_from_slice(&self.alias);
        bytes.extend_from_slice(&self.parent);
        for number in [self.version, self.nonce, self.epoch] {
            bytes.extend_from_slice(&number.to_be_bytes());
        }
        bytes.extend_from_slice(&self.old);
        bytes.extend_from_slice(&self.new);
        for output in &self.outputs {
            bytes.extend_from_slice(&output.commitment);
            bytes.extend_from_slice(&output.envelope);
        }
        bytes
    }

    pub(crate) fn context(&self) -> Commitment {
        digest(EFFECT_DOMAIN, &[&self.body()])
    }

    pub fn sign(&mut self, key: &ml_dsa_65::PrivateKey) -> Result<()> {
        let entropy = Zeroizing::new(random()?);
        self.signature = key.try_sign_with_seed(&entropy, &self.context(), SIGN_DOMAIN)?;
        Ok(())
    }

    pub(crate) fn check(&self, state: &State) -> Result<()> {
        if !state.active
            || self.alias != state.alias
            || self.parent != state.parent()
            || self.version != state.version
            || self.nonce != state.nonce
            || self.epoch != state.epoch
            || self.old != state.balance
        {
            return Err(
                "inactive account or stale parent, balance, version, nonce or epoch".into(),
            );
        }
        if state.version == u64::MAX
            || state.nonce == u64::MAX
            || self.new == self.old
            || self.new == [0; 64]
            || self.proof.len() > MAX_PROOF_BYTES
        {
            return Err("invalid next balance state or proof extent".into());
        }
        for (i, output) in self.outputs.iter().enumerate() {
            if output.commitment == [0; 32]
                || !output.envelope.starts_with(crate::recovery::HEADER)
                || self.outputs[..i]
                    .iter()
                    .any(|prior| prior.commitment == output.commitment)
            {
                return Err("invalid or repeated output".into());
            }
        }
        let key = ml_dsa_65::PublicKey::try_from_bytes(state.key)?;
        if !key.verify(&self.context(), &self.signature, SIGN_DOMAIN) {
            return Err("invalid account signature".into());
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.proof.is_empty() || self.proof.len() > MAX_PROOF_BYTES {
            return Err("invalid proof extent".into());
        }
        let mut bytes = self.body();
        bytes.extend_from_slice(&self.signature);
        bytes.extend_from_slice(&(self.proof.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&self.proof);
        Ok(bytes)
    }

    pub fn decode(mut input: &[u8]) -> Result<Self> {
        if take::<8>(&mut input)? != *TX_MAGIC {
            return Err("unrecognized payment format".into());
        }
        let alias = take(&mut input)?;
        let parent = take(&mut input)?;
        let version = take_u64(&mut input)?;
        let nonce = take_u64(&mut input)?;
        let epoch = take_u64(&mut input)?;
        let old = take(&mut input)?;
        let new = take(&mut input)?;
        let mut outputs = Vec::with_capacity(OUTPUTS);
        for _ in 0..OUTPUTS {
            outputs.push(Output {
                commitment: take(&mut input)?,
                envelope: take(&mut input)?,
            });
        }
        let signature = take(&mut input)?;
        let len = u32::from_be_bytes(take(&mut input)?) as usize;
        if len == 0 || len > MAX_PROOF_BYTES || input.len() != len {
            return Err("noncanonical payment length".into());
        }
        Ok(Self {
            alias,
            parent,
            version,
            nonce,
            epoch,
            old,
            new,
            outputs: outputs.try_into().map_err(|_| "wrong output count")?,
            signature,
            proof: input.to_vec(),
        })
    }
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    let (field, rest) = input
        .split_first_chunk::<N>()
        .ok_or("truncated account encoding")?;
    *input = rest;
    Ok(*field)
}
fn take_u64(input: &mut &[u8]) -> Result<u64> {
    Ok(u64::from_be_bytes(take(input)?))
}
fn take_bool(input: &mut &[u8]) -> Result<bool> {
    match take::<1>(input)? {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => Err("invalid boolean field".into()),
    }
}
