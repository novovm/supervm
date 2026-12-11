//! NOV business definitions compiled by the host and executed by AOEM tasks.
//! The engine receives generic owned tasks, never NOV-specific ABI opcodes.

pub mod direct_nov_fee;
pub mod fixed_supply;
pub(crate) mod native_business;
pub mod nov_privacy;
pub mod nov_transfer_batch;
pub mod quoted_transfer;
pub(crate) mod record_pages;
pub mod uca_application;
pub(crate) mod uca_identity;
pub mod uca_number;
pub mod uca_registration;
pub(crate) mod uca_registration_origin;
pub mod uca_spend_state;
mod uca_state_domain;
