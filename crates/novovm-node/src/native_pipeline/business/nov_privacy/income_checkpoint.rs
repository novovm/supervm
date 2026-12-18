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
                key: debit_key(&self.domain, serial),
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
        writes.extend(self.credit_pages(input, serials.len(), credits, product)?);
        Ok(writes)
    }

    pub(crate) fn paired_accesses(
        &self,
        fee: &Route<'_>,
        serials: &[NodeHash],
    ) -> Result<Vec<DeclaredAccess>> {
        ensure!(
            self.domain == fee.domain && self.id()? != fee.id()?,
            "invalid fee route"
        );
        let mut accesses = self.accesses(serials)?;
        accesses.extend(fee.declarations(true)?);
        ensure!(
            accesses.len() <= crate::native_pipeline::state::tree::MAX_BATCH_READ_KEYS,
            "paired income batch too large"
        );
        Ok(accesses)
    }

    // One consumed debit per pair of credits. Never publish the first reduction
    // until the second reduction and the enclosing debit transition succeed.
    pub(crate) fn paired_changes(
        &self,
        fee: &Route<'_>,
        input: &OwnedStateInput,
        parent: NodeHash,
        serials: &[NodeHash],
        credits: &[u8],
        fees: &[u8],
        mut product: impl FnMut(&[u8], &[u8]) -> Result<Vec<u8>>,
    ) -> Result<Vec<StateChange>> {
        self.paired_accesses(fee, serials)?;
        ensure!(fees.len() == credits.len(), "unpaired fee rows");
        let mut writes = self.changes(input, parent, serials, credits, &mut product)?;
        writes.extend(fee.credit_pages(input, serials.len(), fees, product)?);
        Ok(writes)
    }

    /// Linked v4 qualification boundary, not a production activation.
    /// The local target and controller must come from the same trusted parent.
    /// Neither the target nor its grant is a field of the public payment.
    /// The projector is supplied by the executor,
    /// never decoded from a payment. Project the actual reduced ciphertexts,
    /// including any prior receipts. Return only the complete write set.
    pub(crate) fn projected_payment(
        &self,
        recipient: &Route<'_>,
        treasury: &Route<'_>,
        input: &OwnedStateInput,
        parent: NodeHash,
        projection: NodeHash,
        income: &[u8],
        target: &[u8; 36],
        controller: &[u8; 1952],
        anchor: NodeHash,
        policy: &[u8; 35],
        signed: &[u8],
        verifier: &novovm_exec::pq_signature::MldsaVerifier<'_>,
        verify_linked: impl FnOnce(&[u8]) -> Result<()>,
        serial: NodeHash,
        receipt: &[u8],
        fees: &[u8],
        mut product: impl FnMut(&[u8], &[u8]) -> Result<Vec<u8>>,
        project: impl FnOnce(NodeHash, &[u8; 36], NodeHash, &[u8], &[u8]) -> Result<NodeHash>,
    ) -> Result<Vec<StateChange>> {
        let record = ProjectionRecord(self.domain);
        ensure!(
            input.parent_root() == parent && record.read(input)? == projection,
            "different payment parent"
        );
        ensure!(
            self.domain == recipient.domain
                && self.domain == treasury.domain
                && self.modulus != recipient.modulus
                && self.modulus != treasury.modulus
                && recipient.modulus != treasury.modulus,
            "invalid payment routes"
        );
        ensure!(self.read(input)?.1 == income, "stale payer income");
        ensure!(
            signed.len() == 10070 + 3309 && anchor != [0; 32],
            "invalid linked approval"
        );
        let (frame, signature) = signed.split_at(10070);
        let key_ref = novovm_protocol::uca_spend::spend_key_ref_v1(controller)
            .map_err(|_| anyhow::anyhow!("invalid controller"))?;
        let mut grant: NodeHash = Sha256::new()
            .chain_update(b"NOV/qual/grant")
            .chain_update(key_ref)
            .chain_update(self.modulus)
            .finalize()
            .into();
        grant[31] = 0;
        let message = [b"NOV/linked/qualification/4\0".as_slice(), frame].concat();
        verifier
            .verify(
                controller,
                &message,
                b"NOVOVM/asset/NOV-private-spend/v1",
                signature,
            )
            .map_err(|_| anyhow::anyhow!("invalid payment signature"))?;
        ensure!(
            frame[..32] == self.domain
                && frame[32..64] == projection
                && frame[64..96] == serial
                && &frame[1347..2115] == receipt
                && &frame[2883..3651] == fees,
            "substituted payment effects"
        );
        let statement = [
            target.as_slice(),
            &grant,
            &anchor,
            &self.domain,
            &projection,
            recipient.modulus,
            treasury.modulus,
            self.modulus,
            policy,
            income,
            frame,
        ]
        .concat();
        verify_linked(&statement)?;
        let after: NodeHash = frame[96..128].try_into()?;
        let mut reduced = Vec::new();
        let mut writes = recipient.paired_changes(
            treasury,
            input,
            parent,
            &[serial],
            receipt,
            fees,
            |n, rows| {
                let row = product(n, rows)?;
                reduced.push(row.clone());
                Ok(row)
            },
        )?;
        let [credit, fee] = reduced.as_slice() else {
            anyhow::bail!("missing reduction")
        };
        let next = project(projection, target, after, credit, fee)?;
        writes.push(record.replace(input, parent, projection, next)?);
        Ok(writes)
    }
    fn credit_pages(
        &self,
        input: &OwnedStateInput,
        added: usize,
        credits: &[u8],
        product: impl FnOnce(&[u8], &[u8]) -> Result<Vec<u8>>,
    ) -> Result<Vec<StateChange>> {
        let access = self.declarations(true)?;
        let mut rows = Vec::new();
        let old = if input.read(&access[0].key)?.is_some() {
            let (count, row) = self.read(input)?;
            rows.extend(row);
            count
        } else {
            for page in &access[1..] {
                ensure!(input.read(&page.key)?.is_none(), "orphan income page");
            }
            0
        };
        let count = old
            .checked_add(u64::try_from(added)?)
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
        record_pages::record_changes(&self.prefix()?, &bytes, SIZE)
    }
}

// One projection root per economic domain. This is derived state, never a
// second spending authority. Only a verified AOEM transition may supply next.
pub(crate) struct ProjectionRecord(pub NodeHash);
impl ProjectionRecord {
    const TAG: &'static [u8; 8] = b"NVPD0003";
    fn key(&self) -> Result<Vec<u8>> {
        ensure!(self.0 != [0; 32], "empty directory domain");
        Ok([b"nov/account/directory/v3/".as_slice(), &self.0].concat())
    }
    pub(crate) fn access(&self, write: bool) -> Result<DeclaredAccess> {
        Ok(DeclaredAccess {
            key: self.key()?,
            may_put: write,
            may_delete: false,
        })
    }
    pub(crate) fn read(&self, input: &OwnedStateInput) -> Result<NodeHash> {
        let raw = input
            .read(&self.key()?)?
            .context("missing certified account directory")?;
        ensure!(
            raw.len() == 72 && raw.starts_with(Self::TAG) && raw[8..40] == self.0,
            "invalid directory record"
        );
        let root: NodeHash = raw[40..].try_into()?;
        ensure!(root != [0; 32], "empty projection");
        Ok(root)
    }
    pub(crate) fn replace(
        &self,
        input: &OwnedStateInput,
        parent: NodeHash,
        old: NodeHash,
        next: NodeHash,
    ) -> Result<StateChange> {
        ensure!(
            input.parent_root() == parent
                && self.read(input)? == old
                && next != old
                && next != [0; 32],
            "stale directory transition"
        );
        Ok(StateChange::Put {
            key: self.key()?,
            value: [Self::TAG.as_slice(), &self.0, &next].concat(),
        })
    }

    pub(crate) fn anchor(
        &self,
        chain: u64,
        genesis: NodeHash,
        height: u64,
        block: NodeHash,
        state: NodeHash,
        projection: NodeHash,
    ) -> Result<NodeHash> {
        ensure!(
            chain != 0
                && height != 0
                && [genesis, block, state, projection, self.0]
                    .iter()
                    .all(|x| *x != [0; 32]),
            "invalid projection head"
        );
        Ok(Sha256::new()
            .chain_update(Self::TAG)
            .chain_update(chain.to_be_bytes())
            .chain_update(genesis)
            .chain_update(self.0)
            .chain_update(height.to_be_bytes())
            .chain_update(block)
            .chain_update(state)
            .chain_update(projection)
            .finalize()
            .into())
    }
}

// Never include a checkpoint, route, key epoch or height in the debit conflict key.
fn debit_key(domain: &NodeHash, serial: &NodeHash) -> Vec<u8> {
    [b"nov/account/debit/v1/".as_slice(), domain, serial].concat()
}

/// After independent proof and authorization checks only. No wire admission.
/// Bundle the new debit commitment, ephemeral point and both authenticated
/// ciphertexts into the existing spent marker. No recipient address or
/// secondary balance index is needed to stage these effects.
pub(crate) struct AppendBatch<'a> {
    pub domain: NodeHash,
    pub projection: NodeHash,
    pub anchor: NodeHash,
    pub statements: &'a [[u8; 544]],
}
impl AppendBatch<'_> {
    pub(crate) fn accesses(&self) -> Result<Vec<DeclaredAccess>> {
        ensure!(
            !self.statements.is_empty()
                && self.statements.len() < crate::native_pipeline::state::tree::MAX_BATCH_READ_KEYS
                && self.anchor != [0; 32],
            "invalid append batch"
        );
        let mut access = vec![ProjectionRecord(self.domain).access(true)?];
        let mut seen = BTreeSet::new();
        for row in self.statements {
            let serial: NodeHash = row[128..160].try_into()?;
            ensure!(
                row[..32] == self.domain
                    && row[32..64] == self.projection
                    && row[512..] == self.anchor
                    && row[64..128] == self.statements[0][64..128]
                    && row[384..512] == self.statements[0][384..512],
                "mixed append context"
            );
            ensure!(serial != [0; 32] && seen.insert(serial), "duplicate debit");
            access.push(DeclaredAccess {
                key: debit_key(&self.domain, &serial),
                may_put: true,
                may_delete: false,
            });
        }
        Ok(access)
    }

    // The executor supplies the authenticated append operation, never a
    // caller-selected post-root. Nothing is published by this operation.
    pub(crate) fn stage(
        &self,
        input: &OwnedStateInput,
        parent: NodeHash,
        runtime: &novovm_exec::AoemExecFacade,
        append: impl FnOnce(NodeHash, &[NodeHash]) -> Result<NodeHash>,
    ) -> Result<crate::native_pipeline::state::tree::StagedStateUpdate> {
        let access = self.accesses()?;
        let record = ProjectionRecord(self.domain);
        ensure!(
            input.parent_root() == parent && record.read(input)? == self.projection,
            "stale append parent"
        );
        let mut leaves = Vec::with_capacity(self.statements.len());
        let mut writes = Vec::with_capacity(access.len());
        for (entry, row) in access.into_iter().skip(1).zip(self.statements) {
            ensure!(input.read(&entry.key)?.is_none(), "debit already consumed");
            leaves.push(row[160..192].try_into()?);
            writes.push(StateChange::Put {
                key: entry.key,
                value: row[160..384].to_vec(),
            });
        }
        let next = append(self.projection, &leaves)?;
        writes.push(record.replace(input, parent, self.projection, next)?);
        input.stage_on_runtime(&writes, runtime)
    }
}
