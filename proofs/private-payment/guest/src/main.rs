#![no_main]
risc0_zkvm::guest::entry!(main);

fn main() {
    use risc0_zkvm::guest::env;
    let mut length = [0; 4];
    env::read_slice(&mut length);
    let length = u32::from_le_bytes(length) as usize;
    assert!(length <= nov_private_statement::MAX_WITNESS_BYTES);
    let mut witness = vec![0; length];
    env::read_slice(&mut witness);
    #[cfg(all(feature = "compare-inside", feature = "compare-outside"))]
    compile_error!("select one payment authorization relation");
    #[cfg(feature = "compare-inside")]
    let journal = nov_private_statement::delegated::check_inside(&witness);
    #[cfg(feature = "compare-outside")]
    let journal = nov_private_statement::delegated::check_outside(&witness);
    #[cfg(not(any(feature = "compare-inside", feature = "compare-outside")))]
    let journal = nov_private_statement::check(&witness);
    let journal = journal.expect("invalid NOV payment witness");
    env::commit_slice(&journal);
}
