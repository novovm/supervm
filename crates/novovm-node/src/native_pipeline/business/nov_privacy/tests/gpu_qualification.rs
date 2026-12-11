use super::*;
use crate::native_pipeline::persistence::packet::{
    PacketBudget, RecoveredConfidentialArchive, StagedConfidentialArchive, StoredCandidate,
};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
struct SignedFixture {
    domain: NodeHash,
    transactions: Vec<SpendFixture>,
}

#[derive(Deserialize)]
struct SpendFixture {
    transaction: Vec<u8>,
    ring: [Member; RING_SIZE],
    exact_fee: u64,
    key_image: NodeHash,
    transaction_hash: NodeHash,
    outputs: Vec<PublicOutput>,
}

#[derive(Deserialize)]
struct Member {
    output_index: u64,
    public_key: [u8; 32],
    commitment: [u8; 32],
}

#[test]
#[ignore = "requires a pinned CUDA AOEM library and public signed NOV privacy fixture"]
fn verifies_and_stages_signed_spends_through_the_native_aoem_abi() -> Result<()> {
    let required_file = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .with_context(|| format!("missing {name} for CUDA qualification"))
    };
    let runtime = AoemExecFacade::open(
        required_file("NOVOVM_PRIVACY_QUALIFICATION_AOEM")?,
        Default::default(),
    )?;
    let fixture: SignedFixture = serde_json::from_slice(&std::fs::read(required_file(
        "NOVOVM_PRIVACY_QUALIFICATION_FIXTURE",
    )?)?)?;
    let archive_path = required_file("NOVOVM_PRIVACY_QUALIFICATION_ARCHIVE")?;
    let mut context = context();
    let domain = spend_domain(context.chain_id, context.genesis_config_commitment);
    assert_eq!(fixture.domain, domain);
    assert_eq!(fixture.transactions.len(), 2);
    let rows = &fixture.transactions;
    let first = rows
        .iter()
        .flat_map(|row| row.ring.iter().map(|member| member.output_index))
        .max()
        .context("qualification ring is empty")?
        .checked_add(1)
        .context("qualification output cursor overflow")?;
    let mut writes: Vec<_> = rows
        .iter()
        .flat_map(|row| &row.ring)
        .map(|member| StateChange::Put {
            key: output_key(&domain, member.output_index),
            value: [member.public_key, member.commitment].concat(),
        })
        .collect();
    writes.push(StateChange::Put {
        key: next_output_key(&domain),
        value: first.to_be_bytes().to_vec(),
    });
    let parent = stage_state_update(&Memory::default(), context.parent_state_root, &writes)?;
    context.parent_state_root = parent.root();
    let mut source = Memory(parent.nodes().clone());
    let raw_plan = |context| {
        let signed = rows.iter().map(|row| row.transaction.clone()).collect();
        SpendPlan::from_signed_transactions(&runtime, context, signed, plan_budget())
    };
    let wrong_domain = BatchContext {
        chain_id: context.chain_id + 1,
        ..context
    };
    assert!(raw_plan(wrong_domain).is_err());
    let capture = |context, source: &Memory| {
        let plan = raw_plan(context)?;
        for (candidate, row) in plan.candidates.iter().zip(rows) {
            assert_eq!(candidate.inputs.len(), 1);
            assert_eq!(candidate.inputs[0].key_image, row.key_image);
            assert_eq!(
                candidate.inputs[0].output_indices,
                row.ring.each_ref().map(|member| member.output_index)
            );
            assert_eq!(candidate.output_count, row.outputs.len());
        }
        plan.capture(
            source,
            CaptureBudget {
                keys: 64,
                nodes: 1024,
                bytes: 1024 * 1024,
            },
        )
    };
    let fees: Vec<_> = rows.iter().map(|row| row.exact_fee).collect();
    let mut wrong_fees = fees.clone();
    wrong_fees[1] += 1;
    assert!(capture(context.clone(), &source)?
        .verify(&runtime, &wrong_fees)
        .is_err());

    let staged = capture(context.clone(), &source)?
        .verify(&runtime, &fees)?
        .stage()?;
    assert_eq!(staged.expected_fees(), fees);
    assert_eq!(staged.receipts().len(), rows.len());
    let effects = staged.effects();
    let update = effects.update();
    let root = update.root();
    assert_eq!(update.parent_root(), parent.root());
    assert_ne!(root, parent.root());
    assert_eq!(
        read_state_value(&source, parent.root(), &next_output_key(&domain))?,
        Some(first.to_be_bytes().to_vec())
    );
    source.0.extend(update.nodes().clone());

    let mut next = first;
    for ((row, receipt), verified) in rows
        .iter()
        .zip(staged.receipts())
        .zip(staged.transactions())
    {
        let end = next + row.outputs.len() as u64;
        assert_eq!(receipt.transaction_hash(), row.transaction_hash);
        assert_eq!(receipt.output_indices(), next..end);
        assert_eq!(verified.transaction_hash(), row.transaction_hash);
        assert_eq!(verified.key_images(), [row.key_image]);
        assert_eq!(
            read_state_value(&source, root, &spent_key(&domain, &row.key_image))?,
            Some(row.transaction_hash.to_vec())
        );
        assert!(
            read_state_value(&source, parent.root(), &spent_key(&domain, &row.key_image))?
                .is_none()
        );
        for (index, output) in receipt.output_indices().zip(&row.outputs) {
            assert_eq!(
                read_state_value(&source, root, &output_key(&domain, index))?,
                Some([output.public_key, output.commitment].concat())
            );
        }
        next = end;
    }
    assert_eq!(
        read_state_value(&source, root, &next_output_key(&domain))?,
        Some(next.to_be_bytes().to_vec())
    );
    let encoded: Vec<_> = staged
        .receipts()
        .iter()
        .map(|receipt| receipt.encode().to_vec())
        .collect();
    assert_eq!(
        staged.receipt_batch_commitment(),
        ordered_receipt_commitment(receipt_codec(), &encoded)
    );
    assert_eq!(
        staged.staged_statement_commitment(),
        executed_statement_commitment(
            effects.plan_commitment(),
            root,
            staged.receipt_batch_commitment()
        )
    );

    // Persist the native packet records in a new detached database. Reopen
    // read-only before using any document or receipt for replay.
    let budget = PacketBudget::default();
    let archive = StagedConfidentialArchive::from_verified_stage(&staged, budget)?;
    std::fs::create_dir(&archive_path).context("archive path must be new")?;
    {
        let db = rocksdb::DB::open_default(&archive_path)?;
        let mut writes = rocksdb::WriteBatch::default();
        for (key, value) in archive.records() {
            writes.put(key, value);
        }
        let mut options = rocksdb::WriteOptions::default();
        options.set_sync(true);
        db.write_opt(writes, &options)?;
    }
    let db = rocksdb::DB::open_for_read_only(&rocksdb::Options::default(), &archive_path, false)?;
    let read = |keys: &[Vec<u8>]| {
        db.multi_get(keys)
            .into_iter()
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    };
    let cold = RecoveredConfidentialArchive::load(archive.candidate_id(), budget, read)?
        .context("detached confidential archive missing after reopen")?;
    assert!(matches!(
        StoredCandidate::load(archive.candidate_id(), budget, read),
        Err(error) if error.to_string().contains("requested execution stage")
    ));
    let replayed = SpendPlan::from_signed_transactions(
        &runtime,
        *cold.context(),
        cold.raw_transactions().to_vec(),
        plan_budget(),
    )?
    .capture(
        &source,
        CaptureBudget {
            keys: 64,
            nodes: 1024,
            bytes: 1024 * 1024,
        },
    )?
    .verify(&runtime, &fees)?
    .stage()?;
    for (index, receipt) in replayed.receipts().iter().enumerate() {
        assert_eq!(cold.receipt(index)?, *receipt);
    }
    let checked = cold.checked_replay(&replayed, budget)?;
    let next_context = BatchContext {
        parent_height: context.height,
        parent_state_root: root,
        parent_receipt_root: replayed.receipt_batch_commitment(),
        parent_state_version: context.parent_state_version + u64::try_from(rows.len())?,
        height: context.height + 1,
        ..context
    };
    let indices = (first..next).collect();
    let origins = sealed_fee::collect_replayed_origins(&next_context, &[&checked], &indices)?;
    let repeated = [&checked, &checked];
    assert!(sealed_fee::collect_replayed_origins(&next_context, &repeated, &indices).is_err());
    assert!(sealed_fee::collect_replayed_origins(
        &next_context,
        &[&checked],
        &BTreeSet::from([first - 1]),
    )
    .is_err());
    for wrong in [
        context,
        BatchContext {
            chain_id: context.chain_id + 1,
            ..next_context
        },
        BatchContext {
            genesis_config_commitment: [0; 32],
            ..next_context
        },
        BatchContext {
            parent_state_root: parent.root(),
            ..next_context
        },
        BatchContext {
            parent_receipt_root: context.parent_receipt_root,
            ..next_context
        },
    ] {
        assert!(sealed_fee::collect_replayed_origins(&wrong, &[&checked], &indices).is_err());
    }
    for ((row, receipt), initially_verified) in rows
        .iter()
        .zip(replayed.receipts())
        .zip(staged.transactions())
    {
        let range = receipt.output_indices();
        let transaction_public_key = initially_verified.transaction_public_key()?;
        for index in [range.start, range.end - 1] {
            let origin = checked.output_origin(index)?;
            let ordinal = u8::try_from(index - range.start)?;
            let output = &row.outputs[usize::from(ordinal)];
            let member = RingMember {
                output_index: index,
                public_key: output.public_key,
                commitment: output.commitment,
            };
            assert_eq!(
                sealed_fee::match_replayed_origin(&member, &origins)?,
                origin
            );
            let mut wrong_key = member.clone();
            wrong_key.public_key[0] ^= 1;
            assert!(sealed_fee::match_replayed_origin(&wrong_key, &origins).is_err());
            let mut wrong_commitment = member;
            wrong_commitment.commitment[0] ^= 1;
            assert!(sealed_fee::match_replayed_origin(&wrong_commitment, &origins).is_err());
            assert_eq!(origin.output_index, index);
            assert_eq!(origin.transaction_hash, row.transaction_hash);
            assert_eq!(origin.transaction_public_key, transaction_public_key);
            assert_eq!(origin.output_ordinal, ordinal);
            assert_eq!(origin.public_key, output.public_key);
            assert_eq!(origin.commitment, output.commitment);
            assert_eq!(origin.encrypted_amount, output.encrypted_amount);
            assert_eq!(origin.view_tag, output.view_tag);
            println!(
                "verified output index={} ordinal={} tx={:02x?} R={:02x?}",
                origin.output_index,
                origin.output_ordinal,
                origin.transaction_hash,
                origin.transaction_public_key,
            );
        }
    }
    assert!(checked.output_origin(first - 1).is_err());
    assert!(checked.output_origin(next).is_err());
    println!("detached archive reopened, replayed and rejected by executed candidate loader");

    context.parent_state_root = root;
    let replay = capture(context, &source)?.verify(&runtime, &fees);
    assert!(matches!(replay, Err(error) if error.to_string().contains("key image is spent")));
    println!(
        "verified={} outputs={} parent_root={parent:02x?} staged_root={root:02x?} receipt_root={receipts:02x?}",
        rows.len(),
        next - first,
        parent = parent.root(),
        receipts = staged.receipt_batch_commitment(),
    );
    Ok(())
}
