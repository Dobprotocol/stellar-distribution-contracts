use soroban_sdk::{symbol_short, token::TokenClient, Address, Env};

use crate::{
    errors::Error,
    logic::schedule,
    storage::{self, WITHDRAW_NOTICE_SECONDS},
};

/// Start the clock on taking the collateral back.
///
/// Announced rather than immediate so the exit is visible before it happens.
/// Collateral that can vanish the day before a payment falls due is not
/// collateral, and shareholders get a week to see it leaving.
pub fn announce_withdraw(env: Env, pool: Address) -> Result<u64, Error> {
    let mut position = storage::require_position(&env, &pool)?;
    position.depositor.require_auth();

    if position.remaining <= 0 {
        return Err(Error::NothingToWithdraw);
    }
    if schedule::missed(&env, &position) >= position.miss_threshold {
        return Err(Error::PoolInDefault);
    }

    let now = env.ledger().timestamp();
    position.withdraw_announced_at = now;
    storage::save_position(&env, &position);

    let unlock_at = now + WITHDRAW_NOTICE_SECONDS;
    env.events()
        .publish((symbol_short!("col_ann"), pool), unlock_at);

    Ok(unlock_at)
}

/// Take the collateral back, once the notice has run and the pool is current.
///
/// Only `remaining` ever leaves this way. Anything already seized belongs to
/// the shareholders and stays put until it is pushed into the pool.
pub fn withdraw_collateral(env: Env, pool: Address) -> Result<i128, Error> {
    let mut position = storage::require_position(&env, &pool)?;
    position.depositor.require_auth();

    if position.withdraw_announced_at == 0 {
        return Err(Error::WithdrawNotAnnounced);
    }
    if env.ledger().timestamp() < position.withdraw_announced_at + WITHDRAW_NOTICE_SECONDS {
        return Err(Error::WithdrawNoticeActive);
    }
    // Re-checked at execution, not only at announcement: a payment can fall due
    // during the notice period, and that is exactly when the money is needed.
    if schedule::missed(&env, &position) >= position.miss_threshold {
        return Err(Error::PoolInDefault);
    }

    let amount = position.remaining;
    if amount <= 0 {
        return Err(Error::NothingToWithdraw);
    }

    position.remaining = 0;
    position.withdraw_announced_at = 0;

    TokenClient::new(&env, &position.token).transfer(
        &env.current_contract_address(),
        &position.depositor,
        &amount,
    );

    let depositor = position.depositor.clone();
    if position.seized == 0 {
        storage::remove_position(&env, &pool);
    } else {
        storage::save_position(&env, &position);
    }

    env.events()
        .publish((symbol_short!("col_wdr"), pool), (depositor, amount));

    Ok(amount)
}

/// Call off a pending exit.
pub fn cancel_withdraw(env: Env, pool: Address) -> Result<(), Error> {
    let mut position = storage::require_position(&env, &pool)?;
    position.depositor.require_auth();

    position.withdraw_announced_at = 0;
    storage::save_position(&env, &position);

    env.events().publish((symbol_short!("col_can"), pool), ());

    Ok(())
}
