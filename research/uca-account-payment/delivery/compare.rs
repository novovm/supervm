use super::*;
use hpke_recovery::PROOF_BYTES;
use std::time::Instant;

pub fn run(mode: &str) -> Result<(), ()> {
    let start = Instant::now();
    let ipa = RecoveryIpa::new().map_err(|_| ())?;
    eprintln!("setup_us={}", start.elapsed().as_micros());
    if mode == "bench-check" {
        let mut input = std::io::stdin().lock();
        loop {
            let mut size = [0; 4];
            if input.read(&mut size[..1]).map_err(|_| ())? == 0 {
                return Ok(());
            }
            input.read_exact(&mut size[1..]).map_err(|_| ())?;
            let n = u32::from_be_bytes(size) as usize;
            if !(432..=432 + 3 * PROOF_BYTES + 1).contains(&n) {
                return Err(());
            }
            let mut frame = vec![0; n];
            input.read_exact(&mut frame).map_err(|_| ())?;
            let rows: [[u128; 9]; 3] =
                std::array::from_fn(|i| words(frame[144 * i..144 * i + 144].try_into().unwrap()));
            let now = Instant::now();
            let valid = rows.iter().all(|v| v[..3] == rows[0][..3])
                && (0..3).all(|i| (0..i).all(|j| rows[i][5..7] != rows[j][5..7]))
                && ipa.verify_joint(&rows, &frame[432..]);
            println!("{} {}", valid, now.elapsed().as_micros());
            std::io::stdout().flush().map_err(|_| ())?;
        }
    }
    let mut buf = Zeroizing::new(vec![0; 449 * 3]);
    let mut stdin = std::io::stdin().lock();
    stdin.read_exact(&mut buf).map_err(|_| ())?;
    if stdin.read(&mut [0]).map_err(|_| ())? != 0 {
        return Err(());
    }
    let mut epochs = [0; 3];
    let mut public = [[0u8; 144]; 3];
    let secrets: [&[u8; 241]; 3] =
        std::array::from_fn(|i| buf[i * 449 + 208..(i + 1) * 449].try_into().unwrap());
    for (i, input) in buf.chunks_exact(449).enumerate() {
        epochs[i] = u64::try_from(u128::from_be_bytes(input[48..64].try_into().unwrap()))
            .map_err(|_| ())?;
        if epochs[i] == 0
            || input[64..80] != secrets[i][33..49]
            || input[..48] != buf[..48]
            || public[..i].iter().any(|v| v[80..112] == input[144..176])
        {
            return Err(());
        }
        public[i][..48].copy_from_slice(&input[..48]);
        public[i][48..80].copy_from_slice(
            &Sha256::new()
                .chain_update(b"NOV/payment-view/v1\0")
                .chain_update(&input[112..144])
                .chain_update(&secrets[i][49..81])
                .finalize(),
        );
        public[i][80..].copy_from_slice(&input[144..208]);
    }
    let rows = public.each_ref().map(words);
    let now = Instant::now();
    let mut result = Vec::new();
    match mode {
        "bench-joint" => {
            result.extend(public.concat());
            result.extend(ipa.joint(&rows, epochs, secrets).map_err(|_| ())?);
        }
        "bench-parallel" => {
            let workers = std::thread::available_parallelism()
                .map_err(|_| ())?
                .get()
                .min(rows.len());
            let prove = |i: usize| ipa.prove(&rows[i], epochs[i], secrets[i]).map_err(|_| ());
            for start in (0..rows.len()).step_by(workers) {
                std::thread::scope(|scope| -> Result<(), ()> {
                    let mut tasks = Vec::new();
                    for i in start..(start + workers).min(rows.len()) {
                        tasks.push((
                            i,
                            std::thread::Builder::new()
                                .stack_size(32 << 20)
                                .spawn_scoped(scope, move || prove(i))
                                .map_err(|_| ())?,
                        ));
                    }
                    for (i, t) in tasks {
                        result.extend(public[i]);
                        result.extend(t.join().map_err(|_| ())??);
                    }
                    Ok(())
                })?;
            }
        }
        _ => return Err(()),
    }
    eprintln!("prove_checked_us={}", now.elapsed().as_micros());
    std::io::stdout().write_all(&result).map_err(|_| ())
}
