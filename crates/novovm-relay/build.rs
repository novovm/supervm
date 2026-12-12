// The foreground and SCM owners poll the native transport and carrier on
// the Windows main thread. Reserve address space, commit pages on demand.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-bin=novovm-rendezvous-service=/STACK:16777216");
        println!("cargo:rustc-link-arg-bin=novovm-asas-client=/STACK:8388608");
    }
}
