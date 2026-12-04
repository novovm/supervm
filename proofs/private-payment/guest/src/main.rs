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
    let journal = nov_private_statement::check(&witness).expect("invalid private NOV spend");
    env::commit_slice(&journal);
}
