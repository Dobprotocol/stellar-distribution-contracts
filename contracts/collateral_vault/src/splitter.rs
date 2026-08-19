//! The slice of `splitter_v2` this vault talks to.
//!
//! `ScheduleConfig` and `DistributionConfig` are redeclared here field-for-field.
//! Soroban serialises a `#[contracttype]` struct as a map keyed by field name, so
//! an identical declaration decodes the splitter's value — and this contract does
//! not have to depend on the splitter crate to read it.

use soroban_sdk::{contractclient, contracttype, Address, BytesN, Env};

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct ScheduleConfig {
    pub enabled: bool,
    pub first_distribution_time: u64,
    pub interval_seconds: u64,
    pub total_distributions: u32,
    pub completed_distributions: u32,
}

/// `last_distribution_time` is the field the vault measures compliance with.
/// Every door that opens a round updates it — the admin's `create_distribution`,
/// the snapshot round, and the permissionless scheduled trigger alike.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct DistributionConfig {
    pub min_interval_seconds: u64,
    pub claim_delay_seconds: u64,
    pub round_expiry_seconds: u64,
    pub last_distribution_time: u64,
}

/// Declared without `Result`, on purpose: a failure inside the splitter should
/// trap and revert the whole liquidation rather than be swallowed. Seized
/// collateral must never end up sitting in a pool that cannot distribute it.
#[allow(dead_code)]
#[contractclient(name = "SplitterClient")]
pub trait SplitterInterface {
    fn get_schedule(env: Env) -> Option<ScheduleConfig>;
    fn get_distribution_config(env: Env) -> DistributionConfig;
    fn get_require_snapshot(env: Env) -> bool;
    fn trigger_scheduled_distribution(env: Env, token_address: Address) -> u64;
    fn create_distribution(env: Env, token_address: Address) -> u64;
    fn create_distribution_snapshot(env: Env, token_address: Address, merkle_root: BytesN<32>) -> u64;
}
