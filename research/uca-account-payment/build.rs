use sha2::{Digest, Sha256};
use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-env-changed=NOV_BASEFOLD_SRC");
    println!("cargo:rerun-if-changed=basefold.sha256");
    println!("cargo:rerun-if-changed=src/relation.rs");
    let source = env::var_os("NOV_BASEFOLD_SRC")
        .expect("set NOV_BASEFOLD_SRC to the frozen BaseFold src directory");
    let source = Path::new(&source);
    let out = std::path::PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("basefold");
    for line in include_str!("basefold.sha256").lines() {
        let (expected, name) = line.split_once(' ').unwrap();
        let source_file = source.join(name);
        println!("cargo:rerun-if-changed={}", source_file.display());
        let mut bytes =
            fs::read(&source_file).unwrap_or_else(|e| panic!("{}: {e}", source_file.display()));
        assert_eq!(
            format!("{:x}", Sha256::digest(&bytes)),
            expected,
            "baseline changed: {name}"
        );
        let target = out.join(name);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        if name == "nov_b2_relation.rs" {
            let relation = fs::canonicalize("src/relation.rs").unwrap();
            bytes.extend(
                format!("\n#[path = {:?}]\npub mod account_prototype;\n", relation).as_bytes(),
            );
        }
        fs::write(target, bytes).unwrap();
    }
    if env::var("TARGET").as_deref() == Ok("aarch64-linux-android") {
        cc::Build::new()
            .flag("-march=armv8-a")
            .file(out.join("third_party/xkcp-keccakp1600times4-hybrid.S"))
            .compile("aoem_xkcp_neon");
    }
}
