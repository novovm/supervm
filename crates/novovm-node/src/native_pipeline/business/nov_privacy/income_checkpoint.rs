//! Private NOV checkpoint codec and post-admission staging. No RPC dispatch.
//! The route must be supplied by authenticated policy, never by the payment.
//! This module does not grant debit authority or validate an encryption proof.
use crate::native_pipeline::{
    business::record_pages,
    state::{
        frontier::{DeclaredAccess, OwnedStateInput},
        tree::{NodeHash, StateChange},
    },
};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
const WIDTH: usize = 768;
const SIZE: usize = 8 + 32 + 8 + WIDTH;
const MAGIC: &[u8; 8] = b"NVINC001";

pub(crate) struct Route<'a> {
    pub domain: NodeHash,
    pub routing_commitment: NodeHash,
    pub modulus: &'a [u8; 384],
}
impl Route<'_> {
    fn id(&self) -> Result<NodeHash> {
        ensure!(
            self.domain != [0; 32]
                && self.routing_commitment != [0; 32]
                && self.modulus[0] >= 128
                && self.modulus[383] & 1 == 1,
            "missing income policy"
        );
        Ok(Sha256::new()
            .chain_update(MAGIC)
            .chain_update(self.domain)
            .chain_update(self.routing_commitment)
            .chain_update(self.modulus)
            .finalize()
            .into())
    }
    fn prefix(&self) -> Result<Vec<u8>> {
        Ok([b"nov/income/v1/".as_slice(), &self.id()?].concat())
    }
    pub(crate) fn declarations(&self, write: bool) -> Result<Vec<DeclaredAccess>> {
        record_pages::declarations(&self.prefix()?, SIZE, write)
    }
    pub(crate) fn read(&self, input: &OwnedStateInput) -> Result<(u64, Vec<u8>)> {
        let record = record_pages::read_with(|key| input.read(key), &self.prefix()?, SIZE)?;
        ensure!(
            record.len() == SIZE && record.starts_with(MAGIC) && record[8..40] == self.id()?,
            "income checkpoint mismatch"
        );
        let count = u64::from_le_bytes(record[40..48].try_into()?);
        ensure!(
            count != 0 && record[48..].iter().any(|&v| v != 0),
            "empty income checkpoint"
        );
        Ok((count, record[48..].to_vec()))
    }
    // Never include a checkpoint, route, key epoch or height in the debit conflict key.
    fn conflict(&self, serial: &NodeHash) -> Vec<u8> {
        [b"nov/account/debit/v1/".as_slice(), &self.domain, serial].concat()
    }
    pub(crate) fn accesses(&self, serials: &[NodeHash]) -> Result<Vec<DeclaredAccess>> {
        let mut seen = BTreeSet::new();
        let mut access = self.declarations(true)?;
        ensure!(
            serials.len()
                <= crate::native_pipeline::state::tree::MAX_BATCH_READ_KEYS - access.len(),
            "income writes exceed native batch limit"
        );
        for serial in serials {
            ensure!(
                *serial != [0; 32] && seen.insert(*serial),
                "duplicate or missing debit serial"
            );
            access.push(DeclaredAccess {
                key: self.conflict(serial),
                may_put: true,
                may_delete: false,
            });
        }
        Ok(access)
    }
    // Called only after proof, policy and authorization checks on a common parent.
    // Returns an unpublished write set. It cannot independently commit credits.
    pub(crate) fn changes(
        &self,
        input: &OwnedStateInput,
        parent: NodeHash,
        serials: &[NodeHash],
        credits: &[u8],
        product: impl FnOnce(&[u8], &[u8]) -> Result<Vec<u8>>,
    ) -> Result<Vec<StateChange>> {
        ensure!(
            input.parent_root() == parent
                && !serials.is_empty()
                && serials.len().checked_mul(WIDTH) == Some(credits.len()),
            "wrong parent or credit shape"
        );
        let access = self.accesses(serials)?;
        let conflicts: Vec<_> = access[access.len() - serials.len()..]
            .iter()
            .map(|a| a.key.clone())
            .collect();
        ensure!(
            input.read_many(&conflicts)?.iter().all(Option::is_none),
            "debit already consumed"
        );
        let mut writes: Vec<_> = conflicts
            .into_iter()
            .map(|key| StateChange::Put {
                key,
                value: vec![1],
            })
            .collect();
        let mut rows = Vec::new();
        let old = if input.read(&access[0].key)?.is_some() {
            let (count, row) = self.read(input)?;
            rows.extend(row);
            count
        } else {
            for page in &access[1..access.len() - serials.len()] {
                ensure!(input.read(&page.key)?.is_none(), "orphan income page");
            }
            0
        };
        let count = old
            .checked_add(u64::try_from(serials.len())?)
            .context("income count exhausted")?;
        rows.extend_from_slice(credits);
        let encrypted = product(self.modulus, &rows)?;
        ensure!(
            encrypted.len() == WIDTH && encrypted.iter().any(|&b| b != 0),
            "invalid aggregate"
        );
        let bytes = [
            MAGIC.as_slice(),
            &self.id()?,
            &count.to_le_bytes(),
            &encrypted,
        ]
        .concat();
        writes.extend(record_pages::record_changes(&self.prefix()?, &bytes, SIZE)?);
        Ok(writes)
    }
}
