//! Counting missed payments.
//!
//! Compliance is read from the splitter's `last_distribution_time`: the slots
//! whose due date it has already passed are the slots the pool paid. Everything
//! else about the schedule comes from the position's frozen snapshot, so the
//! answer to "how many payments were missed?" cannot be changed by editing the
//! calendar afterwards.
//!
//! The first cut of this counted `completed_distributions` instead, and that was
//! wrong: that counter only moves for `trigger_scheduled_distribution`, and the
//! platform distributes through `create_distribution` / the snapshot round. An
//! operator paying every cuota on time through the normal door would have been
//! liquidated as if they had paid nothing.

use soroban_sdk::Env;

use crate::splitter::SplitterClient;
use crate::storage::Position;

/// How many slots have fallen due by `now`, counting the first one at
/// `first_distribution_time`. Capped at `total_distributions` when the schedule
/// is finite (0 means unlimited).
pub fn slots_due(first: u64, interval: u64, total: u32, now: u64) -> u32 {
    if interval == 0 || now < first {
        return 0;
    }
    let n = (now - first) / interval + 1;
    let n = if n > u32::MAX as u64 { u32::MAX } else { n as u32 };
    if total > 0 && n > total {
        total
    } else {
        n
    }
}

/// Slots the pool has actually paid for, derived from the last round it opened.
///
/// Any round counts, whichever door opened it and whatever token it paid — the
/// contract cannot know what was *owed*, only that a distribution happened. That
/// is the same latitude the schedule itself gives, and it is the operator's own
/// shareholders who see the amount.
pub fn covered_slots(env: &Env, position: &Position) -> u32 {
    let last = SplitterClient::new(env, &position.pool)
        .get_distribution_config()
        .last_distribution_time;
    slots_due(
        position.first_distribution_time,
        position.interval_seconds,
        position.total_distributions,
        last,
    )
}

/// Payments promised since the collateral was posted, minus payments made.
pub fn missed_with(position: &Position, covered_live: u32, now: u64) -> u32 {
    let due_now = slots_due(
        position.first_distribution_time,
        position.interval_seconds,
        position.total_distributions,
        now,
    );
    let due_since = due_now.saturating_sub(position.slots_due_at_deposit);
    let done_since = covered_live.saturating_sub(position.covered_at_deposit);
    due_since.saturating_sub(done_since)
}

pub fn missed(env: &Env, position: &Position) -> u32 {
    let covered_live = covered_slots(env, position);
    missed_with(position, covered_live, env.ledger().timestamp())
}

/// Misses required to unlock liquidation event `index` (1-based).
///
/// Escalating, not all-or-nothing: with `miss_threshold = 3` and three events
/// the slices unlock at 3, 6 and 9 missed payments. An operator who catches up
/// stops losing collateral.
pub fn misses_required(miss_threshold: u32, event_index: u32) -> u64 {
    (miss_threshold as u64) * (event_index as u64)
}
