fn main() {
    if std::env::var_os("CARGO_FEATURE_K13_ANDROID_OFFLINE").is_none() {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let src = "../../../../crates/novovm-node/src/native_pipeline";
    for (from, to) in [
        ("state/tree.rs", "mod.rs"),
        ("state/tree/batch.rs", "batch.rs"),
        ("state/tree/initial.rs", "initial.rs"),
        ("state/tree/read_batch.rs", "read_batch.rs"),
        ("business/record_pages.rs", "record_pages.rs"),
        ("business/uca_state_domain.rs", "uca_state_domain.rs"),
    ] {
        let path = format!("{src}/{from}");
        println!("cargo:rerun-if-changed={path}");
        std::fs::copy(path, out.join(to)).unwrap();
    }
    std::fs::write(
        out.join("modules.rs"),
        "#[path=\"mod.rs\"] pub mod tree; mod record_pages; mod uca_state_domain;",
    )
    .unwrap();
}
