//! Test scaffolding.
//!
//! The vault is exercised against a stand-in splitter rather than the real one.
//! That is not laziness: the interesting cases are all about a *hostile* pool —
//! a schedule switched off mid-flight, a trigger that refuses, a calendar
//! rewritten under the collateral — and a mock is the only way
//! to put the splitter in those states on demand. Behaviour against the real
//! contract is covered by the testnet script.

use soroban_sdk::{
    contract, contractimpl, contracttype,
    testutils::{Address as _, Ledger as _},
    token::{Client as TokenClient, StellarAssetClient as TokenAdminClient},
    Address, Env,
};

use crate::{
    contract::{CollateralVault, CollateralVaultClient},
    splitter::{DistributionConfig, ScheduleConfig},
};

#[contracttype]
pub enum MockKey {
    Schedule,
    RequireSnapshot,
    NextRound,
    LastDistribution,
    /// Forces the trigger to trap, standing in for any splitter-side refusal
    /// the vault cannot anticipate.
    FailTrigger,
}

#[contract]
pub struct MockSplitter;

#[contractimpl]
impl MockSplitter {
    pub fn mock_set_schedule(env: Env, schedule: ScheduleConfig) {
        env.storage().instance().set(&MockKey::Schedule, &schedule);
    }

    pub fn mock_clear_schedule(env: Env) {
        env.storage().instance().remove(&MockKey::Schedule);
    }

    pub fn mock_set_completed(env: Env, completed: u32) {
        let mut schedule: ScheduleConfig = env.storage().instance().get(&MockKey::Schedule).unwrap();
        schedule.completed_distributions = completed;
        env.storage().instance().set(&MockKey::Schedule, &schedule);
    }

    pub fn mock_set_enabled(env: Env, enabled: bool) {
        let mut schedule: ScheduleConfig = env.storage().instance().get(&MockKey::Schedule).unwrap();
        schedule.enabled = enabled;
        env.storage().instance().set(&MockKey::Schedule, &schedule);
    }

    /// "This pool has paid its first `slots` cuotas." Expressed the way the
    /// real splitter records it: a `last_distribution_time` that has passed the
    /// due date of slot `slots`.
    pub fn mock_set_paid_through(env: Env, slots: u32) {
        let schedule: ScheduleConfig = env.storage().instance().get(&MockKey::Schedule).unwrap();
        let last = if slots == 0 {
            0
        } else {
            schedule.first_distribution_time + schedule.interval_seconds * (slots as u64 - 1)
        };
        env.storage().instance().set(&MockKey::LastDistribution, &last);
    }

    pub fn get_distribution_config(env: Env) -> DistributionConfig {
        DistributionConfig {
            min_interval_seconds: 0,
            claim_delay_seconds: 0,
            round_expiry_seconds: 30 * 24 * 3600,
            last_distribution_time: env
                .storage()
                .instance()
                .get(&MockKey::LastDistribution)
                .unwrap_or(0),
        }
    }

    pub fn mock_set_require_snapshot(env: Env, value: bool) {
        env.storage().instance().set(&MockKey::RequireSnapshot, &value);
    }

    pub fn mock_set_fail_trigger(env: Env, value: bool) {
        env.storage().instance().set(&MockKey::FailTrigger, &value);
    }

    pub fn get_schedule(env: Env) -> Option<ScheduleConfig> {
        env.storage().instance().get(&MockKey::Schedule)
    }

    pub fn get_require_snapshot(env: Env) -> bool {
        env.storage()
            .instance()
            .get(&MockKey::RequireSnapshot)
            .unwrap_or(false)
    }

    /// Mirrors `ScheduleConfig::can_trigger_scheduled` closely enough to be
    /// honest about when the real splitter would refuse.
    pub fn trigger_scheduled_distribution(env: Env, _token_address: Address) -> u64 {
        if env
            .storage()
            .instance()
            .get(&MockKey::FailTrigger)
            .unwrap_or(false)
        {
            panic!("trigger refused");
        }

        let mut schedule: ScheduleConfig = env
            .storage()
            .instance()
            .get(&MockKey::Schedule)
            .expect("no schedule");
        if !schedule.enabled {
            panic!("schedule disabled");
        }
        if schedule.total_distributions > 0
            && schedule.completed_distributions >= schedule.total_distributions
        {
            panic!("schedule completed");
        }
        let next = schedule.first_distribution_time
            + schedule.interval_seconds * schedule.completed_distributions as u64;
        if env.ledger().timestamp() < next {
            panic!("not due");
        }

        schedule.completed_distributions += 1;
        env.storage().instance().set(&MockKey::Schedule, &schedule);
        stamp_distribution(&env);
        bump_round(&env)
    }

    pub fn create_distribution(env: Env, _token_address: Address) -> u64 {
        stamp_distribution(&env);
        bump_round(&env)
    }

    pub fn create_distribution_snapshot(
        env: Env,
        _token_address: Address,
        _merkle_root: soroban_sdk::BytesN<32>,
    ) -> u64 {
        stamp_distribution(&env);
        bump_round(&env)
    }
}

/// The real splitter updates `last_distribution_time` on every round it opens,
/// whichever door opened it. The mock has to, or the vault would read a pool
/// that just paid as one that never has.
fn stamp_distribution(env: &Env) {
    let now = env.ledger().timestamp();
    env.storage().instance().set(&MockKey::LastDistribution, &now);
}

fn bump_round(env: &Env) -> u64 {
    let id: u64 = env.storage().instance().get(&MockKey::NextRound).unwrap_or(0);
    env.storage().instance().set(&MockKey::NextRound, &(id + 1));
    id
}

pub const HOUR: u64 = 3600;
pub const MONTH: u64 = 30 * 24 * HOUR;
pub const START: u64 = 1_700_000_000;

pub struct Setup<'a> {
    pub env: Env,
    pub vault: CollateralVaultClient<'a>,
    pub splitter: MockSplitterClient<'a>,
    pub pool: Address,
    pub token: Address,
    pub token_client: TokenClient<'a>,
    pub admin: Address,
    pub operator: Address,
}

/// A vault with an allow-listed token, a funded operator, and a pool whose
/// monthly schedule starts one month out and runs twelve times.
pub fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(START);

    let admin = Address::generate(&env);
    let operator = Address::generate(&env);

    let vault_id = env.register(CollateralVault, ());
    let vault = CollateralVaultClient::new(&env, &vault_id);
    vault.initialize(&admin);

    let pool = env.register(MockSplitter, ());
    let splitter = MockSplitterClient::new(&env, &pool);
    splitter.mock_set_schedule(&ScheduleConfig {
        enabled: true,
        first_distribution_time: START + MONTH,
        interval_seconds: MONTH,
        total_distributions: 12,
        completed_distributions: 0,
    });

    let issuer = Address::generate(&env);
    let asset = env.register_stellar_asset_contract_v2(issuer.clone());
    let token = asset.address();
    TokenAdminClient::new(&env, &token).mint(&operator, &1_000_000);

    vault.set_token_allowed(&token, &true);

    Setup {
        token_client: TokenClient::new(&env, &token),
        env,
        vault,
        splitter,
        pool,
        token,
        admin,
        operator,
    }
}

impl<'a> Setup<'a> {
    /// Post 90,000 of collateral: three slices of 30,000, one per three misses.
    pub fn post_default_collateral(&self) {
        self.vault
            .deposit_collateral(&self.pool, &self.operator, &self.token, &90_000, &3, &3);
    }

    /// Move to the moment the nth scheduled payment falls due.
    pub fn at_slot(&self, n: u64) {
        self.env.ledger().set_timestamp(START + MONTH * n);
    }
}
