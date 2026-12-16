//! Node-local NUAP acceptance. One synced replacement per completed admission
//! group, never an authority for votes, execution, signatures or finality.
use super::*;
use novovm_protocol::uca_application::SignedApplicationGrantV1;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::PathBuf;

const TAG: &[u8] = b"NOVOVM-NUAP-PENDING-1";
const LIMIT: usize = MAX_POOL_BYTES + MAX_POOL * 4 + TAG.len() + 8 + 32 + 32;

#[derive(Default)]
pub(super) struct Journal {
    file: Option<PathBuf>,
    prefix: Vec<u8>,
    saved: BTreeSet<Hash>,
    pub(super) replay: VecDeque<(Hash, Vec<u8>)>,
    pub(super) restoring: bool,
    pub(super) dirty: bool,
}

impl Journal {
    pub(super) fn open(node: &ResidentNode) -> Result<Self> {
        let Some(dir) = node.application_store.as_deref() else {
            return Ok(Self::default());
        };
        Self::load(
            dir,
            node.template.chain_id,
            node.template.genesis_config_commitment,
        )
    }

    fn load(dir: &Path, chain: u64, genesis: Hash) -> Result<Self> {
        let path = dir.join("nuap-pending.v1");
        let mut j = Self {
            prefix: [TAG, &chain.to_be_bytes(), &genesis].concat(),
            file: Some(path.clone()),
            ..Self::default()
        };
        let f = match std::fs::File::open(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(j),
            other => other?,
        };
        let mut data = Vec::new();
        f.take(LIMIT as u64 + 1).read_to_end(&mut data)?;
        ensure!(
            (j.prefix.len() + 32..=LIMIT).contains(&data.len()),
            "NUAP journal length"
        );
        let (body, checksum) = data.split_at(data.len() - 32);
        ensure!(
            Sha256::digest(body)[..] == *checksum,
            "NUAP journal checksum"
        );
        let mut bytes = body
            .strip_prefix(j.prefix.as_slice())
            .context("NUAP journal domain")?;
        let mut total = 0;
        while !bytes.is_empty() {
            let mut len = [0; 4];
            bytes.read_exact(&mut len)?;
            let n = u32::from_be_bytes(len) as usize;
            ensure!(
                n <= bytes.len() && n <= MAX_POOL_BYTES - total && j.saved.len() < MAX_POOL,
                "NUAP journal bounds"
            );
            let (raw, tail) = bytes.split_at(n);
            let cmd = SignedApplicationGrantV1::decode(raw)?.intent;
            ensure!(
                cmd.selector.chain_id == chain && cmd.selector.genesis == genesis,
                "NUAP journal selector"
            );
            let id = cmd.command_id()?;
            ensure!(j.saved.insert(id), "duplicate NUAP journal command");
            j.replay.push_back((id, raw.to_vec()));
            total += n;
            bytes = tail;
        }
        j.restoring = !j.saved.is_empty();
        Ok(j)
    }

    pub(super) fn durable(&self, id: &Hash) -> bool {
        self.file.is_some() && self.saved.contains(id)
    }

    pub(super) fn received(&self, id: &Hash) -> bool {
        self.file.is_none() || self.saved.contains(id)
    }

    fn replace(&self, body: &[u8]) -> Result<()> {
        let path = self.file.as_ref().context("journal path")?;
        let temp = path.with_extension("next");
        // Single database owner. Only a previous, unpublished temp may remain.
        match std::fs::remove_file(&temp) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&temp)?;
        f.write_all(body)?;
        f.write_all(&Sha256::digest(body))?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(temp, path)?;
        #[cfg(unix)]
        std::fs::File::open(path.parent().context("journal directory")?)?.sync_all()?;
        Ok(())
    }
}

impl RpcLifecycle {
    pub(super) fn checkpoint_applications(&mut self) -> Result<()> {
        let j = &mut self.application_journal;
        if !j.dirty || j.file.is_none() || j.restoring {
            return Ok(());
        }
        let _timing = crate::native_pipeline::profile::span(
            crate::native_pipeline::profile::Phase::NuapCheckpoint,
        );
        let mut data = j.prefix.clone();
        let mut ids = BTreeSet::new();
        for id in &self.order {
            if let Some(Pending {
                input: AdmissionInput::Application(raw),
                ..
            }) = self.pending.get(id)
            {
                ensure!(ids.insert(*id), "duplicate NUAP order");
                data.extend_from_slice(&u32::try_from(raw.len())?.to_be_bytes());
                data.extend_from_slice(raw);
            }
        }
        ensure!(
            ids.len()
                == self
                    .pending
                    .values()
                    .filter(|p| matches!(p.input, AdmissionInput::Application(_)))
                    .count(),
            "incomplete NUAP order"
        );
        ensure!(data.len() + 32 <= LIMIT, "NUAP checkpoint overflow");
        if ids != j.saved {
            j.replace(&data)?;
            j.saved = ids;
        }
        j.dirty = false;
        Ok(())
    }
}

#[cfg(all(test, feature = "iroh-transport"))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires NOVOVM_NUAP_SAMPLE_DIR containing real signed NUAP inputs"]
    fn signed_journal_reopen_and_corruption() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let input = PathBuf::from(std::env::var_os("NOVOVM_NUAP_SAMPLE_DIR").context("samples")?);
        let first = std::fs::read(input.join("0.nuap"))?;
        let second = std::fs::read(input.join("1.nuap"))?;
        let cmd = SignedApplicationGrantV1::decode(&first)?.intent;
        let id = cmd.command_id()?;
        let chain = cmd.selector.chain_id;
        let genesis = cmd.selector.genesis;
        let open = || Journal::load(dir.path(), chain, genesis);
        let original = open()?;
        assert!(!original.received(&id));
        let mut group = original.prefix.clone();
        for raw in [&first, &second] {
            group.extend_from_slice(&(raw.len() as u32).to_be_bytes());
            group.extend_from_slice(raw);
        }
        original.replace(&group)?;
        std::fs::write(dir.path().join("nuap-pending.next"), b"torn")?;
        let reopened = open()?;
        assert!(reopened.restoring && reopened.received(&id));
        assert_eq!(reopened.replay.len(), 2);
        assert_eq!(reopened.replay[0], (id, first.clone()));
        assert_eq!(reopened.replay[1].1, second);
        assert!(Journal::load(dir.path(), chain + 1, genesis).is_err());
        group.extend_from_slice(&(first.len() as u32).to_be_bytes());
        group.extend_from_slice(&first);
        original.replace(&group)?;
        assert!(open().is_err());
        original.replace(&original.prefix)?;
        assert!(!open()?.restoring);
        std::fs::write(original.file.unwrap(), b"torn")?;
        assert!(open().is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires real NUAP inputs and an audited list of sample indices"]
    fn signed_group_process_exit() -> Result<()> {
        let input = PathBuf::from(std::env::var_os("NOVOVM_NUAP_SAMPLE_DIR").context("samples")?);
        let indices =
            std::fs::read_to_string(std::env::var_os("NOVOVM_NUAP_INDICES").context("indices")?)?;
        let mut signed = Vec::new();
        for line in indices.lines() {
            let index = line.parse::<usize>()?;
            signed.push(std::fs::read(input.join(format!("{index}.nuap")))?);
        }
        let cmd = SignedApplicationGrantV1::decode(signed.first().context("empty sample")?)?.intent;
        let chain = cmd.selector.chain_id;
        let genesis = cmd.selector.genesis;
        const CHILD: &str = "NOVOVM_NUAP_TEST_CHILD_DIR";
        if let Some(path) = std::env::var_os(CHILD) {
            let dir = PathBuf::from(path);
            std::fs::create_dir(&dir)?;
            let owner = Journal::load(&dir, chain, genesis)?;
            let mut group = owner.prefix.clone();
            for raw in &signed {
                group.extend_from_slice(&u32::try_from(raw.len())?.to_be_bytes());
                group.extend_from_slice(raw);
            }
            let start = std::time::Instant::now();
            owner.replace(&group)?;
            eprintln!(
                "rows={} checkpoint_us={}",
                signed.len(),
                start.elapsed().as_micros()
            );
            // Skip Rust destructors, without stopping any node or shared process.
            std::process::exit(73);
        }
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("owned");
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--ignored", "--nocapture", "signed_group_process_exit"])
            .env(CHILD, &dir)
            .status()?;
        assert_eq!(status.code(), Some(73));
        let start = std::time::Instant::now();
        let recovered = Journal::load(&dir, chain, genesis)?;
        eprintln!("reopen_us={}", start.elapsed().as_micros());
        assert_eq!(recovered.replay.len(), signed.len());
        for ((id, raw), original) in recovered.replay.iter().zip(&signed) {
            assert_eq!(raw, original);
            assert_eq!(
                *id,
                SignedApplicationGrantV1::decode(original)?
                    .intent
                    .command_id()?
            );
        }
        Ok(())
    }
}
