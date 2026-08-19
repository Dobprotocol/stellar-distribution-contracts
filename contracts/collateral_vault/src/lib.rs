#![no_std]

//! # Collateral Vault
//!
//! A pool operator promises a distribution schedule. This contract lets them
//! back that promise with money: collateral is posted in an accepted token and,
//! if the schedule is missed, anyone can seize a slice of it and push it into
//! the pool as the distribution the operator failed to make.
//!
//! Two properties do the real work here:
//!
//! 1. **The terms are frozen at deposit.** The operator picks `miss_threshold`
//!    and `events_total` — they are terms of the offer, like the APR — but once
//!    posted they cannot be moved. An operator who sees a liquidation coming
//!    cannot raise the threshold to escape it.
//!
//! 2. **The schedule is frozen too.** The operator is the pool's admin and can
//!    call `disable_schedule()` or re-`set_schedule()` on the splitter. If we
//!    read the schedule live, that alone would erase every missed payment. So
//!    the vault snapshots the schedule's *terms* at deposit and reads only
//!    `last_distribution_time` from the chain — the field every distribution
//!    path updates. The only way to lower the miss count is to actually
//!    distribute.

mod contract;
mod errors;
mod logic;
mod splitter;
mod storage;

pub use contract::{CollateralVault, CollateralVaultClient};
pub use errors::Error;
pub use storage::Position;

#[cfg(test)]
mod tests;
