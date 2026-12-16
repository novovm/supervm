//! Qualification bridge to AOEM ten-offline. Only pipes, no witness files.
//! Compile with zkvm_executor (ten-offline) and zeroize. The node fixture
//! independently pins this executable and the parameters before invoking it.
use std::{
    io::{Read, Write},
    time::Instant,
};
use zeroize::Zeroizing;
use zkvm_executor::native_uca::public_policy_qualification::{
    prove_ten_offline_vector, TenVectorVerifier,
};
fn main() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}
fn run() {
    let mode = std::env::args().nth(1).unwrap();
    let mut params = vec![
        0;
        u32::from_le_bytes({
            let mut len = [0; 4];
            std::io::stdin().read_exact(&mut len).unwrap();
            len
        }) as usize
    ];
    std::io::stdin().read_exact(&mut params).unwrap();
    let mut data = Zeroizing::new(Vec::with_capacity(30000));
    std::io::stdin().take(30000).read_to_end(&mut data).unwrap();
    assert!(data.len() >= 547 && &data[..8] == b"AONK1310" && data[8..16] == 1u64.to_le_bytes());
    let statement = data[16..112].try_into().unwrap();
    let public = data[112..480].try_into().unwrap();
    let fee = data[480..547].try_into().unwrap();
    let body = &data[547..];
    match mode.as_str() {
        "prove" => {
            assert!(data.len() <= 1889);
            let proof = prove_ten_offline_vector(&params, statement, public, fee, body)
                .expect("ten-slot prover");
            assert_eq!(proof.len(), 29408);
            std::io::stdout().write_all(&proof).unwrap();
        }
        "verify" => {
            assert_eq!(body.len(), 29408);
            let vk = TenVectorVerifier::prepare(&params).unwrap();
            let start = Instant::now();
            vk.verify(statement, public, fee, body)
                .expect("independent verification");
            let us = start.elapsed().as_micros();
            for i in [80, 144, 176, 240, 304] {
                let mut bad: [u8; 368] = *public;
                bad[i] ^= 1;
                assert!(vk.verify(statement, &bad, fee, body).is_err());
            }
            let mut bad_fee: [u8; 67] = *fee;
            bad_fee[35] ^= 1;
            assert!(vk.verify(statement, public, &bad_fee, body).is_err());
            let mut bad_statement: [u8; 96] = *statement;
            bad_statement[0] ^= 1;
            assert!(vk.verify(&bad_statement, public, fee, body).is_err());
            let mut bad = body.to_vec();
            bad[1024] ^= 1;
            assert!(vk.verify(statement, public, fee, &bad).is_err());
            assert!(vk.verify(statement, public, fee, &body[1..]).is_err());
            println!("verified_us={us} negative=9");
        }
        _ => panic!("unknown operation"),
    }
}
