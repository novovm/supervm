// Compile the frozen BaseFold implementation without editing its checkout.
include!(concat!(env!("OUT_DIR"), "/basefold/lib.rs"));

pub mod account;
pub mod ledger;
pub mod recovery;

#[cfg(test)]
mod open_selection;
#[cfg(test)]
mod hidden_asset_gate_tests;

#[cfg(test)]
mod device_evidence;
