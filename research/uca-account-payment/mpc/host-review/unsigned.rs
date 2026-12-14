//! A standalone research-only executable. No signer, reservation or state writer.
#[cfg(not(all(target_os = "linux", feature = "unsigned-review")))]
compile_error!("Linux unsigned review only");
#[cfg(target_os = "linux")]
#[path = "../../examples/linux/mod.rs"]
mod linux;

#[cfg(target_os = "linux")]
fn main() {
    if let Err(error) = linux::run() {
        eprintln!("unsigned review rejected: {error}");
        std::process::exit(1);
    }
}
