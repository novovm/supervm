// Compile the frozen BaseFold implementation without editing its checkout.
include!(concat!(env!("OUT_DIR"), "/basefold/lib.rs"));

pub mod account;
pub mod ledger;
pub mod recovery;
