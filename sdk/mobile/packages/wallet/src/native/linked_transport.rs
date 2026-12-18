//! Local v3 transport for a verifier already holding authenticated routes.
//! This is not an anonymity protocol. Equality responses still depend on n.
//! Never expose local directory lookups or forward expanded frames.
use anyhow::{ensure, Result};

const TAG: &[u8; 8] = b"NVLNK003";
pub const FRAME: usize = 10070;
pub const PACKED: usize = FRAME - 1152 - 768 + 8;
const INCOME: usize = 1347 + 3072;

pub struct Pins<'a> {
    pub domain: &'a [u8; 32],
    pub root: &'a [u8; 32],
    pub recipient: &'a [u8; 384],
    pub treasury: &'a [u8; 384],
    pub payer: &'a [u8; 384],
    pub income: &'a [u8; 768],
    pub policy: &'a [u8; 35],
}
impl Pins<'_> {
    fn check(&self, frame: &[u8]) -> Result<()> {
        ensure!(
            frame.len() == FRAME
                && frame[..32] == *self.domain
                && frame[32..64] == *self.root
                && frame[160..544] == *self.recipient
                && frame[544..928] == *self.treasury
                && frame[928..1312] == *self.payer
                && frame[1312..1347] == *self.policy
                && frame[INCOME..INCOME + 768] == *self.income,
            "wrong certified linked inputs"
        );
        Ok(())
    }
    /// Omit redundant fields without changing the signed or proven transcript.
    pub fn pack(&self, frame: &[u8]) -> Result<Vec<u8>> {
        self.check(frame)?;
        Ok([
            TAG.as_slice(),
            &frame[..160],
            &frame[1312..INCOME],
            &frame[INCOME + 768..],
        ]
        .concat())
    }
    /// Always verify the original signature AND linked proof after restoration.
    pub fn restore(&self, wire: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            wire.len() == PACKED && wire.starts_with(TAG),
            "wrong linked format"
        );
        let b = &wire[8..];
        let frame = [
            &b[..160],
            self.recipient,
            self.treasury,
            self.payer,
            &b[160..INCOME - 1152],
            self.income,
            &b[INCOME - 1152..],
        ]
        .concat();
        self.check(&frame)?;
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_requires_exact_directory_and_preserves_the_signed_message() -> Result<()> {
        let pins = Pins {
            domain: &[1; 32],
            root: &[2; 32],
            recipient: &[3; 384],
            treasury: &[4; 384],
            payer: &[5; 384],
            income: &[6; 768],
            policy: &[7; 35],
        };
        let mut raw = vec![8; FRAME];
        for (a, b, x) in [
            (0, 32, 1),
            (32, 64, 2),
            (160, 544, 3),
            (544, 928, 4),
            (928, 1312, 5),
            (INCOME, INCOME + 768, 6),
            (1312, 1347, 7),
        ] {
            raw[a..b].fill(x);
        }
        let wire = pins.pack(&raw)?;
        assert_eq!(wire.len(), PACKED);
        assert_eq!(pins.restore(&wire)?, raw);
        for i in [0, 32, 160, 544, 928, 1312, INCOME] {
            raw[i] ^= 1;
            assert!(pins.pack(&raw).is_err());
            raw[i] ^= 1;
        }
        assert!(pins.restore(&wire[1..]).is_err());
        assert!(pins.restore(&[wire.as_slice(), &[0]].concat()).is_err());
        let mut other = wire;
        other[0] ^= 1;
        assert!(pins.restore(&other).is_err());
        Ok(())
    }
}
