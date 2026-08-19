use soroban_sdk::{symbol_short, token::TokenClient, Address, Env};

use crate::{
    errors::Error,
    logic::schedule,
    splitter::SplitterClient,
    storage::{self, Position, MAX_LIQUIDATION_EVENTS, MIN_LIQUIDATION_EVENTS},
};

/// Post collateral against a pool's distribution schedule.
///
/// ## Arguments
/// * `pool` - The splitter whose schedule this collateral backs
/// * `depositor` - Who funds it, and who gets whatever is left back
/// * `token` - Must be on the accepted-collateral list
/// * `amount` - Collateral amount, in the token's own units
/// * `miss_threshold` - Missed payments per liquidation event
/// * `events_total` - How many slices the collateral is cut into (1..=3)
///
/// `miss_threshold` and `events_total` are the operator's call, and they are
/// public — an investor reads them before deciding the pool is worth entering.
/// What the contract guarantees is that they never change afterwards.
pub fn deposit_collateral(
    env: Env,
    pool: Address,
    depositor: Address,
    token: Address,
    amount: i128,
    miss_threshold: u32,
    events_total: u32,
) -> Result<(), Error> {
    depositor.require_auth();

    if amount <= 0 {
        return Err(Error::InvalidAmount);
    }
    if events_total < MIN_LIQUIDATION_EVENTS || events_total > MAX_LIQUIDATION_EVENTS {
        return Err(Error::InvalidEventCount);
    }
    if miss_threshold == 0 {
        return Err(Error::InvalidMissThreshold);
    }
    if !storage::is_token_allowed(&env, &token) {
        return Err(Error::TokenNotAllowed);
    }
    if storage::get_position(&env, &pool).is_some() {
        return Err(Error::PositionExists);
    }

    let splitter = SplitterClient::new(&env, &pool);

    // Without an on-chain schedule there is no objective "this payment was
    // missed" — the calendar lives off-chain and the vault cannot see it. The
    // operator has to commit the schedule on-chain first (`set_schedule`).
    let live = splitter.get_schedule().ok_or(Error::ScheduleNotUsable)?;
    if !live.enabled || live.interval_seconds == 0 {
        return Err(Error::ScheduleNotUsable);
    }

    let now = env.ledger().timestamp();
    let position = Position {
        pool: pool.clone(),
        depositor: depositor.clone(),
        token: token.clone(),
        deposited: amount,
        remaining: amount,
        seized: 0,
        miss_threshold,
        events_total,
        events_executed: 0,
        first_distribution_time: live.first_distribution_time,
        interval_seconds: live.interval_seconds,
        total_distributions: live.total_distributions,
        slots_due_at_deposit: schedule::slots_due(
            live.first_distribution_time,
            live.interval_seconds,
            live.total_distributions,
            now,
        ),
        covered_at_deposit: schedule::slots_due(
            live.first_distribution_time,
            live.interval_seconds,
            live.total_distributions,
            splitter.get_distribution_config().last_distribution_time,
        ),
        created_at: now,
        withdraw_announced_at: 0,
    };

    TokenClient::new(&env, &token).transfer(&depositor, &env.current_contract_address(), &amount);
    storage::save_position(&env, &position);

    env.events().publish(
        (symbol_short!("col_dep"), pool),
        (depositor, token, amount, miss_threshold, events_total),
    );

    Ok(())
}

/// Add to an existing position. Anyone may fund it — raising the cover is never
/// against the shareholders' interest.
///
/// The extra money spreads across the liquidation events still to come, because
/// a slice is always `remaining / events_left`, never a figure fixed at deposit.
pub fn top_up(env: Env, pool: Address, from: Address, amount: i128) -> Result<(), Error> {
    from.require_auth();

    if amount <= 0 {
        return Err(Error::InvalidAmount);
    }

    let mut position = storage::require_position(&env, &pool)?;
    position.deposited = position
        .deposited
        .checked_add(amount)
        .ok_or(Error::Overflow)?;
    position.remaining = position
        .remaining
        .checked_add(amount)
        .ok_or(Error::Overflow)?;

    TokenClient::new(&env, &position.token).transfer(
        &from,
        &env.current_contract_address(),
        &amount,
    );
    storage::save_position(&env, &position);

    env.events()
        .publish((symbol_short!("col_top"), pool), (from, amount));

    Ok(())
}
