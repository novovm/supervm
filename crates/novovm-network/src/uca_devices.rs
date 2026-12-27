//! Number-scoped device bindings. A stored key is a routing pin, never a grant.
//! The caller must verify live ownership and read the original certified selector.
use crate::product_overlay::{
    peer_id_from_mldsa65_public_key_v1 as peer_id, MLDSA65_PUBLIC_KEY_BYTES,
};
use anyhow::{ensure, Context, Result};
use novovm_protocol::{
    native_query::ApplicationGrantViewV1, uca_application::ApplicationGrantSelectorV1,
    uca_number::parse_identity_number,
};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::RwLock,
};

pub fn matches_certified_grant(
    selector: &ApplicationGrantSelectorV1,
    grant: &ApplicationGrantViewV1,
    height: u64,
    root: [u8; 32],
) -> bool {
    grant.height == height
        && grant.state_root == root
        && grant.permits_device_at_observed_height(selector, grant.revision)
}

struct Slot {
    path: PathBuf,
    peer: Option<String>,
}
#[derive(Default)]
pub struct NumberedDevices(RwLock<BTreeMap<String, Slot>>);
impl NumberedDevices {
    /// Directory is private to the chain, application and service public key.
    pub fn open<'a>(directory: &Path, numbers: impl Iterator<Item = &'a str>) -> Result<Self> {
        let mut slots = BTreeMap::new();
        for number in numbers {
            parse_identity_number(number)?;
            ensure!(number.bytes().all(|b| b.is_ascii_digit()), "invalid number");
            std::fs::create_dir_all(directory)?;
            let path = directory.join(format!("{number}.pub"));
            let peer = match std::fs::read(&path) {
                Ok(key) => {
                    ensure!(
                        key.len() == MLDSA65_PUBLIC_KEY_BYTES,
                        "invalid registered key"
                    );
                    Some(peer_id(&key))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            ensure!(
                slots
                    .insert(number.to_owned(), Slot { path, peer })
                    .is_none(),
                "duplicate UCA"
            );
        }
        Ok(Self(RwLock::new(slots)))
    }
    pub fn has_pending(&self) -> bool {
        self.0
            .read()
            .is_ok_and(|r| r.values().any(|s| s.peer.is_none()))
    }
    pub fn registered(&self, id: &str) -> Option<String> {
        self.0
            .read()
            .ok()?
            .iter()
            .find(|(_, s)| s.peer.as_deref() == Some(id))
            .map(|(n, _)| n.clone())
    }
    pub fn accepts_candidate(&self, number: &str, id: &str) -> bool {
        self.0.read().is_ok_and(|r| {
            r.get(number)
                .is_some_and(|s| s.peer.as_deref().is_none_or(|p| p == id))
        })
    }
    /// Only after live channel binding, signed challenge and current numbered grant.
    #[cfg(feature = "iroh-transport")]
    pub fn bind_verified(
        &self,
        number: &str,
        peer: &crate::native_application::AuthenticatedApplicationPeerV1,
        key: &[u8],
    ) -> Result<()> {
        ensure!(
            peer.authenticates_mldsa65_key(key),
            "device not on this channel"
        );
        self.record(number, peer.id(), key)
    }
    #[cfg(any(test, feature = "iroh-transport"))]
    fn record(&self, number: &str, id: &str, key: &[u8]) -> Result<()> {
        ensure!(
            key.len() == MLDSA65_PUBLIC_KEY_BYTES && peer_id(key) == id,
            "peer mismatch"
        );
        let mut slots = self
            .0
            .write()
            .map_err(|_| anyhow::anyhow!("device registry unavailable"))?;
        ensure!(
            !slots
                .iter()
                .any(|(other, s)| other != number && s.peer.as_deref() == Some(id)),
            "device already assigned"
        );
        let slot = slots.get_mut(number).context("number not permitted")?;
        if let Some(pin) = &slot.peer {
            ensure!(pin == id, "device replacement requires separate approval");
            return Ok(());
        }
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&slot.path)?;
        file.write_all(key)?;
        file.sync_all()?;
        slot.peer = Some(id.to_owned());
        Ok(())
    }
}

#[test]
fn numbered_device_reopen_and_conflict() -> Result<()> {
    let dir = std::env::temp_dir().join(format!(
        "novonet-device-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let open = || NumberedDevices::open(&dir, ["3011300"].into_iter());
    let book = open()?;
    let k = vec![1; 1952];
    let other = vec![2; 1952];
    let id = peer_id(&k);
    assert!(book.has_pending() && !book.accepts_candidate("301500", &id));
    assert!(
        book.record("301500", &id, &k).is_err() && book.record("3011300", &id, &other).is_err()
    );
    book.record("3011300", &id, &k)?;
    let b = open()?;
    assert_eq!(b.registered(&id).as_deref(), Some("3011300"));
    assert!(!b.has_pending() && b.record("3011300", &peer_id(&other), &other).is_err());
    std::fs::remove_file(dir.join("3011300.pub"))?;
    std::fs::remove_dir(dir)?;
    Ok(())
}
