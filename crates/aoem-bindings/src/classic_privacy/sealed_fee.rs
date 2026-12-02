use super::{AoemDyn, SpendLocations, MAX_BATCH_TRANSACTIONS, MAX_TRANSACTION_BYTES, PROFILE};
use anyhow::{ensure, Result};
use serde::Serialize;

// AOEMFEE1 header, two difference points, two disjunction proofs and three
// length-prefixed range proofs, each bounded to the canonical maximum.
pub const MAX_FEE_PROOF_BYTES: usize = 8 + 2 * 32 + 2 * 128 + 6 + 3 * (6 * 32 + 2 * (1 + 10 * 32));
const INSPECT_SEALED: &str = "InspectFeeSealedSpendLocations";

/// Public commitments signed by the transaction's attachment seal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FeeSealedStatement {
    pub spend_binding: [u8; 32],
    pub transfer_amount: [u8; 32],
    pub rounded_quote: [u8; 32],
    pub charged_fee: [u8; 32],
    pub authorized_cap: [u8; 32],
    pub service_budget: [u8; 32],
    pub network_budget: [u8; 32],
}

pub struct FeeSealedTransaction<'a> {
    pub signed_transaction: &'a [u8],
    pub statement: &'a FeeSealedStatement,
    pub fee_proof: &'a [u8],
}

#[derive(Serialize)]
struct InspectRequest<'a> {
    version: u32,
    profile: &'static str,
    operation: &'static str,
    expected_domain: [u8; 32],
    transactions: Vec<Attachment<'a>>,
}

#[derive(Serialize)]
struct Attachment<'a> {
    transaction_hex: String,
    fee_statement: &'a FeeSealedStatement,
    fee_proof_hex: String,
}

impl AoemDyn {
    /// Recover the parent lookup coordinates bound by each attachment.
    /// The inspection response carries no authority to spend or settle fees.
    pub fn inspect_fee_sealed_spend_locations(
        &self,
        transactions: &[FeeSealedTransaction<'_>],
        expected_domain: [u8; 32],
    ) -> Result<Vec<SpendLocations>> {
        ensure!(
            (1..=MAX_BATCH_TRANSACTIONS).contains(&transactions.len()),
            "sealed spend-location inspection exceeds the ABI batch limit"
        );
        let mut wire = Vec::with_capacity(transactions.len());
        for tx in transactions {
            ensure!(
                (1..=MAX_TRANSACTION_BYTES).contains(&tx.signed_transaction.len())
                    && (1..=MAX_FEE_PROOF_BYTES).contains(&tx.fee_proof.len()),
                "sealed transaction or fee proof is outside the ABI byte bounds"
            );
            wire.push(Attachment {
                transaction_hex: crate::to_hex_lower(tx.signed_transaction),
                fee_statement: tx.statement,
                fee_proof_hex: crate::to_hex_lower(tx.fee_proof),
            });
        }
        let payload = serde_json::to_vec(&InspectRequest {
            version: 2,
            profile: PROFILE,
            operation: INSPECT_SEALED,
            expected_domain,
            transactions: wire,
        })?;
        let locations =
            self.decode_spend_locations(&payload, INSPECT_SEALED, transactions.len())?;
        ensure!(
            locations.iter().all(|item| item.encoded_fee == 0),
            "AOEM sealed spend-location response contains a public fee"
        );
        Ok(locations)
    }
}
