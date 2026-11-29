//! Wire and state encodings of legacy assigned and finalized-position numbers.
use super::*;

pub(in super::super) trait PublicNumber: Copy + Eq {
    type Bytes: AsRef<[u8]>;
    type Review: DeserializeOwned + Into<NumberMappingReview<Self>>;
    const AUTHORITY: &'static [u8; 8];
    const MAPPING: &'static [u8; 8];
    const WIDTH: usize;
    fn forward(chain: u64, genesis: &[u8; 32], identity: &str) -> Result<Vec<u8>>;
    fn reverse(self, chain: u64, genesis: &[u8; 32]) -> Result<Vec<u8>>;
    fn bytes(self) -> Self::Bytes;
    fn decode(bytes: &[u8]) -> Result<Self>;
    fn check_height(self, _height: u64) -> Result<()> {
        Ok(())
    }
    fn add_to_report(self, report: &mut serde_json::Value);
}
impl PublicNumber for u64 {
    type Bytes = [u8; 8];
    type Review = UcaNumberMappingReviewV1;
    const AUTHORITY: &'static [u8; 8] = b"NVUCAN01";
    const MAPPING: &'static [u8; 8] = b"NVUCAM01";
    const WIDTH: usize = 8;
    fn forward(chain: u64, genesis: &[u8; 32], identity: &str) -> Result<Vec<u8>> {
        identity_number_key(chain, genesis, identity)
    }
    fn reverse(self, chain: u64, genesis: &[u8; 32]) -> Result<Vec<u8>> {
        number_identity_key(chain, genesis, self)
    }
    fn bytes(self) -> Self::Bytes {
        self.to_be_bytes()
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(u64::from_be_bytes(bytes.try_into()?))
    }
    fn add_to_report(self, report: &mut serde_json::Value) {
        report["uca_number"] = self.into();
    }
}
impl PublicNumber for UcaOriginV1 {
    type Bytes = [u8; 12];
    type Review = UcaOriginMappingReviewV1;
    const AUTHORITY: &'static [u8; 8] = b"NVUCAN02";
    const MAPPING: &'static [u8; 8] = b"NVUCAM02";
    const WIDTH: usize = 12;
    fn forward(chain: u64, genesis: &[u8; 32], identity: &str) -> Result<Vec<u8>> {
        identity_origin_key(chain, genesis, identity)
    }
    fn reverse(self, chain: u64, genesis: &[u8; 32]) -> Result<Vec<u8>> {
        origin_identity_key(chain, genesis, self)
    }
    fn bytes(self) -> Self::Bytes {
        self.to_bytes()
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_bytes(bytes)?)
    }
    fn check_height(self, height: u64) -> Result<()> {
        ensure!(
            self.height <= height,
            "UCA number origin follows the certified head"
        );
        Ok(())
    }
    fn add_to_report(self, report: &mut serde_json::Value) {
        report["number_scheme"] = "novovm_uca_finalized_origin_v1".into();
        report["uca_number"] = self.to_string().into();
        report["origin"] = serde_json::json!({"height": self.height, "index": self.index});
    }
}
