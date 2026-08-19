use soroban_sdk::{contract, contractimpl, contractmeta, symbol_short, Address, BytesN, Env};

use crate::{
    errors::Error,
    logic::{allow_list, deposit, liquidate, schedule, withdraw},
    storage::{self, Position},
};

contractmeta!(
    key = "desc",
    val = "Collateral posted against a pool's distribution schedule. Missed payments let anyone seize a slice and pay it to shareholders."
);

pub trait CollateralVaultTrait {
    // ========== Lifecycle ==========

    /// Set the vault admin. Callable once.
    fn initialize(env: Env, admin: Address) -> Result<(), Error>;

    /// **ADMIN ONLY** Nominate a new admin. Two-step, so a typo cannot orphan
    /// the allow-list.
    fn propose_admin(env: Env, new_admin: Address) -> Result<(), Error>;

    /// Accept a pending nomination.
    fn accept_admin(env: Env) -> Result<(), Error>;

    fn get_admin(env: Env) -> Result<Address, Error>;

    // ========== Accepted collateral ==========

    /// **ADMIN ONLY** Add or remove a token from the accepted-collateral list.
    fn set_token_allowed(env: Env, token: Address, allowed: bool) -> Result<(), Error>;

    fn is_token_allowed(env: Env, token: Address) -> bool;

    // ========== Posting collateral ==========

    /// Post collateral against a pool's distribution schedule.
    ///
    /// The pool must have an enabled on-chain schedule and must not require
    /// Merkle snapshots — see the errors of the same name.
    fn deposit_collateral(
        env: Env,
        pool: Address,
        depositor: Address,
        token: Address,
        amount: i128,
        miss_threshold: u32,
        events_total: u32,
    ) -> Result<(), Error>;

    /// Add to an existing position. Open to anyone.
    fn top_up(env: Env, pool: Address, from: Address, amount: i128) -> Result<(), Error>;

    // ========== Default ==========

    /// **ANYONE** Seize the next slice of collateral from a pool in default.
    /// Returns the amount seized.
    fn liquidate(env: Env, pool: Address) -> Result<i128, Error>;

    /// **ANYONE** Send seized collateral to the pool and open the distribution
    /// round the operator failed to open. Returns the round id, or `None` on a
    /// snapshot pool, where the collateral is delivered but the round needs an
    /// off-chain Merkle root (see `push_to_pool_snapshot`).
    fn push_to_pool(env: Env, pool: Address) -> Result<Option<u64>, Error>;

    /// Same, through `create_distribution` — only goes through in a transaction
    /// the pool admin signed. For pools whose schedule has already finished, where
    /// `push_to_pool` no longer has a slot to fill.
    fn push_to_pool_admin(env: Env, pool: Address) -> Result<u64, Error>;

    /// Same, through `create_distribution_snapshot`: delivers the seized
    /// collateral and opens the Merkle round that pays it out, in one signature
    /// from the pool admin.
    fn push_to_pool_snapshot(env: Env, pool: Address, merkle_root: BytesN<32>) -> Result<u64, Error>;

    // ========== Exit ==========

    /// **DEPOSITOR ONLY** Announce an exit. Returns when it unlocks.
    fn announce_withdraw(env: Env, pool: Address) -> Result<u64, Error>;

    /// **DEPOSITOR ONLY** Take back the un-seized collateral after the notice.
    fn withdraw_collateral(env: Env, pool: Address) -> Result<i128, Error>;

    /// **DEPOSITOR ONLY** Call off a pending exit.
    fn cancel_withdraw(env: Env, pool: Address) -> Result<(), Error>;

    // ========== Reads ==========

    fn get_position(env: Env, pool: Address) -> Option<Position>;

    /// Payments promised since the collateral was posted that were not made.
    fn get_missed(env: Env, pool: Address) -> Result<u32, Error>;

    fn is_liquidatable(env: Env, pool: Address) -> Result<bool, Error>;

    /// What the next liquidation would seize, at today's balance.
    fn get_next_slice(env: Env, pool: Address) -> Result<i128, Error>;

    /// Missed payments still needed before the next slice unlocks. 0 means now.
    fn get_misses_until_next(env: Env, pool: Address) -> Result<u32, Error>;
}

#[contract]
pub struct CollateralVault;

#[contractimpl]
impl CollateralVaultTrait for CollateralVault {
    fn initialize(env: Env, admin: Address) -> Result<(), Error> {
        if storage::has_admin(&env) {
            return Err(Error::AlreadyInitialized);
        }
        storage::write_admin(&env, &admin);
        env.events().publish((symbol_short!("adm_set"),), admin);
        Ok(())
    }

    fn propose_admin(env: Env, new_admin: Address) -> Result<(), Error> {
        storage::require_admin(&env)?;
        storage::write_pending_admin(&env, &new_admin);
        env.events().publish((symbol_short!("adm_prop"),), new_admin);
        Ok(())
    }

    fn accept_admin(env: Env) -> Result<(), Error> {
        let pending = storage::read_pending_admin(&env).ok_or(Error::NoPendingAdmin)?;
        pending.require_auth();
        storage::write_admin(&env, &pending);
        storage::clear_pending_admin(&env);
        env.events().publish((symbol_short!("adm_set"),), pending);
        Ok(())
    }

    fn get_admin(env: Env) -> Result<Address, Error> {
        storage::read_admin(&env)
    }

    fn set_token_allowed(env: Env, token: Address, allowed: bool) -> Result<(), Error> {
        allow_list::set_token_allowed(env, token, allowed)
    }

    fn is_token_allowed(env: Env, token: Address) -> bool {
        storage::is_token_allowed(&env, &token)
    }

    fn deposit_collateral(
        env: Env,
        pool: Address,
        depositor: Address,
        token: Address,
        amount: i128,
        miss_threshold: u32,
        events_total: u32,
    ) -> Result<(), Error> {
        deposit::deposit_collateral(
            env,
            pool,
            depositor,
            token,
            amount,
            miss_threshold,
            events_total,
        )
    }

    fn top_up(env: Env, pool: Address, from: Address, amount: i128) -> Result<(), Error> {
        deposit::top_up(env, pool, from, amount)
    }

    fn liquidate(env: Env, pool: Address) -> Result<i128, Error> {
        liquidate::liquidate(env, pool)
    }

    fn push_to_pool(env: Env, pool: Address) -> Result<Option<u64>, Error> {
        liquidate::push_to_pool(env, pool)
    }

    fn push_to_pool_admin(env: Env, pool: Address) -> Result<u64, Error> {
        liquidate::push_to_pool_admin(env, pool)
    }

    fn push_to_pool_snapshot(env: Env, pool: Address, merkle_root: BytesN<32>) -> Result<u64, Error> {
        liquidate::push_to_pool_snapshot(env, pool, merkle_root)
    }

    fn announce_withdraw(env: Env, pool: Address) -> Result<u64, Error> {
        withdraw::announce_withdraw(env, pool)
    }

    fn withdraw_collateral(env: Env, pool: Address) -> Result<i128, Error> {
        withdraw::withdraw_collateral(env, pool)
    }

    fn cancel_withdraw(env: Env, pool: Address) -> Result<(), Error> {
        withdraw::cancel_withdraw(env, pool)
    }

    fn get_position(env: Env, pool: Address) -> Option<Position> {
        storage::get_position(&env, &pool)
    }

    fn get_missed(env: Env, pool: Address) -> Result<u32, Error> {
        let position = storage::require_position(&env, &pool)?;
        Ok(schedule::missed(&env, &position))
    }

    fn is_liquidatable(env: Env, pool: Address) -> Result<bool, Error> {
        let position = storage::require_position(&env, &pool)?;
        if position.events_executed >= position.events_total || position.remaining <= 0 {
            return Ok(false);
        }
        let missed = schedule::missed(&env, &position) as u64;
        let needed =
            schedule::misses_required(position.miss_threshold, position.events_executed + 1);
        Ok(missed >= needed)
    }

    fn get_next_slice(env: Env, pool: Address) -> Result<i128, Error> {
        let position = storage::require_position(&env, &pool)?;
        Ok(liquidate::next_slice(&position))
    }

    fn get_misses_until_next(env: Env, pool: Address) -> Result<u32, Error> {
        let position = storage::require_position(&env, &pool)?;
        if position.events_executed >= position.events_total {
            return Ok(0);
        }
        let missed = schedule::missed(&env, &position) as u64;
        let needed =
            schedule::misses_required(position.miss_threshold, position.events_executed + 1);
        Ok(needed.saturating_sub(missed) as u32)
    }
}
