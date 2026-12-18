use super::*;
use novovm_node::native_pipeline::{
    business::uca_spend_state::{
        account_record_changes, controller_membership, AssetAccountAuthorityV2,
    },
    state::tree::{empty_root, stage_state_update, NodeHash, StateNodeReader},
};
use std::collections::BTreeMap;

struct Reader(BTreeMap<NodeHash, Vec<u8>>);
impl StateNodeReader for Reader {
    fn read_node(&self, key: &NodeHash) -> Result<Option<Vec<u8>>> {
        Ok(self.0.get(key).cloned())
    }
}

#[test]
fn controller_paths_use_native_records_and_reject_stale_keys() -> Result<()> {
    let mut key = [97; 32];
    let mut transaction = [0x43; 32];
    if let Ok(material) = std::env::var("NOV_TEST_VERIFIED_FRAME") {
        ensure!(
            material.len() == 128 && material.is_ascii(),
            "invalid qualification material"
        );
        for (i, byte) in transaction.iter_mut().chain(key.iter_mut()).enumerate() {
            *byte = u8::from_str_radix(&material[i * 2..i * 2 + 2], 16)?;
        }
        eprintln!("using supplied payment digest and controller reference");
    }
    let chain = 7u64;
    let genesis = [0x51; 32];
    let mut changes = Vec::new();
    for i in 1..=64u8 {
        changes.extend(account_record_changes(
            chain,
            &genesis,
            &AssetAccountAuthorityV2 {
                account: vec![i; 32],
                asset: 1,
                active: i != 3,
                current_spend_epoch: 129,
                management_key_ref: if i == 33 { key } else { [i + 64; 32] },
                recovery_key_ref: Some([222; 32]),
            },
        )?);
    }
    let update = stage_state_update(&Reader(BTreeMap::new()), empty_root(), &changes)?;
    let root = update.root();
    let db = Reader(update.nodes().clone());
    let load =
        |id, epoch, key| controller_membership(&db, root, chain, &genesis, &[id; 32], epoch, key);
    assert!(load(3, 129, [67; 32]).is_err());
    assert!(load(33, 128, key).is_err());
    assert!(load(33, 129, [98; 32]).is_err());
    assert!(load(65, 129, [129; 32]).is_err());
    let paths = load(33, 129, key)?;
    assert_eq!(paths.recovery, Some([222; 32]));
    assert!(paths.length.len() > 4 || paths.page.len() > 4);
    for p in [&paths.length, &paths.page] {
        assert!(p.windows(2).all(|w| w[0].bit > w[1].bit));
    }
    // Optional independent AOEM circuit qualification with only test records.
    if let Some(exe) = std::env::var_os("NOV_TEST_CONTROLLER_MEMBER") {
        use std::{
            io::Write,
            process::{Command, Stdio},
        };
        let mut child = Command::new(exe).stdin(Stdio::piped()).spawn()?;
        let mut out = child.stdin.take().unwrap();
        out.write_all(&root)?;
        out.write_all(&transaction)?;
        out.write_all(&key)?;
        for path in [paths.length, paths.page] {
            out.write_all(&u16::try_from(path.len())?.to_be_bytes())?;
            for branch in path {
                out.write_all(&[u8::try_from(branch.bit)?])?;
                out.write_all(&branch.sibling)?;
            }
        }
        drop(out);
        ensure!(
            child.wait()?.success(),
            "independent controller proof failed"
        );
    }
    Ok(())
}
