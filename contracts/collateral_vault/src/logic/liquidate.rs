use soroban_sdk::{symbol_short, token::TokenClient, Address, Env};

use crate::{
    errors::Error,
    logic::schedule,
    splitter::SplitterClient,
    storage::{self, Position},
};

/// Size of the next slice: what is left, split across the events still to come.
///
/// Deriving it instead of storing it means top-ups spread evenly and the last
/// event always empties the position — no dust left behind by rounding.
pub fn next_slice(position: &Position) -> i128 {
    let events_left = position.events_total.saturating_sub(position.events_executed);
    if events_left == 0 || position.remaining <= 0 {
        return 0;
    }
    position.remaining / (events_left as i128)
}

/// Seize one slice of the collateral. **Anyone may call this** — it is not a
/// favour the operator does the shareholders.
///
/// Seizing and paying out are two calls on purpose. The pool admin is also the
/// party in default, and they can leave their own splitter unable to accept a
/// distribution (by disabling the schedule, say). If seizure depended on the
/// payout succeeding, that would be a way to keep the collateral. It does not:
/// once seized, the money has left the operator's reach for good, and
/// `push_to_pool` can be retried by anyone, forever.
pub fn liquidate(env: Env, pool: Address) -> Result<i128, Error> {
    let mut position = storage::require_position(&env, &pool)?;

    if position.events_executed >= position.events_total {
        return Err(Error::AllEventsExecuted);
    }

    let missed = schedule::missed(&env, &position);
    let event_index = position.events_executed + 1;
    if (missed as u64) < schedule::misses_required(position.miss_threshold, event_index) {
        return Err(Error::NotLiquidatable);
    }

    let slice = next_slice(&position);
    if slice <= 0 {
        return Err(Error::NothingToSeize);
    }

    position.remaining -= slice;
    position.seized = position.seized.checked_add(slice).ok_or(Error::Overflow)?;
    position.events_executed = event_index;
    // An exit in flight is off the table: the pool is in default.
    position.withdraw_announced_at = 0;
    storage::save_position(&env, &position);

    env.events().publish(
        (symbol_short!("col_liq"), pool),
        (slice, event_index, missed),
    );

    Ok(slice)
}

/// Hand every seized token to the pool. Permissionless.
///
/// Two shapes, decided by the pool, not by the caller:
///
/// * **Live-balance pool** — transfer *and* open the round in one call. If the
///   splitter will not open a round the transfer is rolled back too, so the
///   money stays here rather than stranding in a contract only the delinquent
///   admin controls. Returns the round id.
/// * **Snapshot pool** — transfer only, and return `None`. A snapshot round
///   needs a Merkle root computed off-chain over the holders, which nothing
///   on-chain can produce; `trigger_scheduled_distribution` is disabled there
///   for exactly that reason. The collateral still leaves the operator's reach
///   and lands in the pool's distributable balance, where the next round —
///   opened by anyone with the root, including `push_to_pool_snapshot` below —
///   pays it out to shareholders. The one thing it cannot do is come back out
///   any other way: an un-allocated balance leaves a splitter through a
///   distribution or not at all.
pub fn push_to_pool(env: Env, pool: Address) -> Result<Option<u64>, Error> {
    let mut position = storage::require_position(&env, &pool)?;

    let amount = position.seized;
    if amount <= 0 {
        return Err(Error::NothingToPush);
    }

    position.seized = 0;
    storage::save_position(&env, &position);

    let splitter = SplitterClient::new(&env, &pool);

    TokenClient::new(&env, &position.token).transfer(
        &env.current_contract_address(),
        &pool,
        &amount,
    );

    if splitter.get_require_snapshot() {
        env.events()
            .publish((symbol_short!("col_park"), pool), (amount,));
        return Ok(None);
    }

    // Traps — and so reverts the transfer above — if the schedule is disabled,
    // finished, not yet due, or inside the splitter's own time-gate.
    let round_id = splitter.trigger_scheduled_distribution(&position.token);

    env.events()
        .publish((symbol_short!("col_push"), pool), (amount, round_id));

    Ok(Some(round_id))
}

/// Same payout, through the splitter's admin-only door.
///
/// Only useful once the schedule has run its course: `trigger_scheduled_distribution`
/// refuses a completed schedule, and seized collateral would otherwise have no
/// way out. The call is open to anyone, but `create_distribution` checks the
/// splitter's admin itself, so it only goes through in a transaction that
/// admin signed. The vault grants nobody anything here.
pub fn push_to_pool_admin(env: Env, pool: Address) -> Result<u64, Error> {
    let mut position = storage::require_position(&env, &pool)?;

    let amount = position.seized;
    if amount <= 0 {
        return Err(Error::NothingToPush);
    }

    position.seized = 0;
    storage::save_position(&env, &position);

    TokenClient::new(&env, &position.token).transfer(
        &env.current_contract_address(),
        &pool,
        &amount,
    );

    let round_id = SplitterClient::new(&env, &pool).create_distribution(&position.token);

    env.events()
        .publish((symbol_short!("col_push"), pool), (amount, round_id));

    Ok(round_id)
}

/// The snapshot pool's version of the admin door: transfer the seized
/// collateral and open the Merkle round that pays it out in the same call.
///
/// `merkle_root` is the pool's own snapshot root, computed off-chain over the
/// participation-token holders. As above, the vault authorises nothing — the
/// splitter checks its own admin — so this only lands inside a transaction the
/// pool admin signed. It exists so that the payout of seized collateral is one
/// signature, not "transfer now, remember to distribute later".
pub fn push_to_pool_snapshot(
    env: Env,
    pool: Address,
    merkle_root: soroban_sdk::BytesN<32>,
) -> Result<u64, Error> {
    let mut position = storage::require_position(&env, &pool)?;

    let amount = position.seized;
    if amount <= 0 {
        return Err(Error::NothingToPush);
    }

    position.seized = 0;
    storage::save_position(&env, &position);

    TokenClient::new(&env, &position.token).transfer(
        &env.current_contract_address(),
        &pool,
        &amount,
    );

    let round_id =
        SplitterClient::new(&env, &pool).create_distribution_snapshot(&position.token, &merkle_root);

    env.events()
        .publish((symbol_short!("col_push"), pool), (amount, round_id));

    Ok(round_id)
}
