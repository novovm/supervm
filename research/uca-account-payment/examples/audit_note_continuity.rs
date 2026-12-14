use nov_uca_account_payment::{account::Result, nov_b2_relation::Public};
use std::{env, fs, path::Path};

fn load(dir: &Path) -> Result<Public> {
    Public::from_research_public_bits(&fs::read(dir.join("public.bits"))?)
        .ok_or_else(|| "invalid BaseFold public fixture encoding".into())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [first, next, alternative] = args.as_slice() else {
        return Err("expected first, respend and competing public archive directories".into());
    };
    let first = load(Path::new(first))?;
    let next = load(Path::new(next))?;
    let alternative = load(Path::new(alternative))?;

    if first.chain_id != next.chain_id
        || next.chain_id != alternative.chain_id
        || first.genesis != next.genesis
        || next.genesis != alternative.genesis
        || first.effect_contract != next.effect_contract
        || next.effect_contract != alternative.effect_contract
        || first.anchor_height >= next.anchor_height
        || next.anchor_height != alternative.anchor_height
        || next.parent_root != alternative.parent_root
        || next.anchor_block != alternative.anchor_block
    {
        return Err("unexpected archive domain or certified anchor sequence".into());
    }
    if first.nullifier == next.nullifier
        || next.nullifier != alternative.nullifier
        || first.delegated_key_ref == next.delegated_key_ref
        || first.delegated_key_ref == alternative.delegated_key_ref
        || next.delegated_key_ref == alternative.delegated_key_ref
        || next.outputs.iter().any(|(commitment, _)| {
            alternative
                .outputs
                .iter()
                .any(|(other, _)| commitment == other)
        })
    {
        return Err("unexpected spend identity or authorization reuse".into());
    }

    // The public decoder has an anchor and nullifier, but no consumed note
    // commitment field. This audit does not prove metadata unlinkability,
    // validate proofs, or establish the private predecessor opening.
    println!(
        "successive_anchor_heights={} -> {}",
        first.anchor_height, next.anchor_height
    );
    println!(
        "separate_spends_distinct_nullifiers=true separate_spends_distinct_delegated_keys=true"
    );
    println!(
        "competing_spends_same_nullifier=true distinct_delegated_keys=true disjoint_outputs=true"
    );
    Ok(())
}
