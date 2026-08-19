use soroban_sdk::{testutils::Address as _, Address, Env};

use crate::logic::schedule::{missed_with, misses_required, slots_due};
use crate::storage::Position;

const MONTH: u64 = 30 * 24 * 3600;
const START: u64 = 1_700_000_000;

#[test]
fn nothing_is_due_before_the_first_payment() {
    assert_eq!(slots_due(START, MONTH, 12, START - 1), 0);
    assert_eq!(slots_due(START, MONTH, 12, START), 1);
}

#[test]
fn slots_accrue_one_per_interval_and_stop_at_the_total() {
    assert_eq!(slots_due(START, MONTH, 12, START + MONTH), 2);
    assert_eq!(slots_due(START, MONTH, 12, START + MONTH * 11), 12);
    // The schedule is twelve payments long; year three adds nothing.
    assert_eq!(slots_due(START, MONTH, 12, START + MONTH * 40), 12);
}

#[test]
fn zero_total_means_open_ended() {
    assert_eq!(slots_due(START, MONTH, 0, START + MONTH * 40), 41);
}

fn position(env: &Env, slots_at_deposit: u32, covered_at_deposit: u32) -> Position {
    Position {
        pool: Address::generate(env),
        depositor: Address::generate(env),
        token: Address::generate(env),
        deposited: 90_000,
        remaining: 90_000,
        seized: 0,
        miss_threshold: 3,
        events_total: 3,
        events_executed: 0,
        first_distribution_time: START,
        interval_seconds: MONTH,
        total_distributions: 12,
        slots_due_at_deposit: slots_at_deposit,
        covered_at_deposit,
        created_at: START,
        withdraw_announced_at: 0,
    }
}

#[test]
fn a_pool_that_pays_on_time_is_never_in_default() {
    let env = Env::default();
    let p = position(&env, 0, 0);
    for n in 1..=12u64 {
        // n payments due, n made.
        assert_eq!(missed_with(&p, n as u32, START + MONTH * (n - 1)), 0);
    }
}

#[test]
fn misses_accrue_one_per_skipped_payment() {
    let env = Env::default();
    let p = position(&env, 0, 0);
    assert_eq!(missed_with(&p, 0, START), 1);
    assert_eq!(missed_with(&p, 0, START + MONTH * 2), 3);
    assert_eq!(missed_with(&p, 2, START + MONTH * 2), 1);
}

/// The collateral backs the schedule from the day it is posted. A pool that was
/// already four payments behind does not owe those four to the new collateral.
#[test]
fn arrears_from_before_the_deposit_are_not_charged() {
    let env = Env::default();
    let p = position(&env, 5, 1);
    assert_eq!(missed_with(&p, 1, START + MONTH * 4), 0);
    assert_eq!(missed_with(&p, 1, START + MONTH * 5), 1);
}

/// Whatever the splitter reports as covered, it can only ever *lower* the debt
/// by rising: the deposit-time baseline plus a saturating subtraction means a
/// counter that goes backwards — a re-`set_schedule`, a splitter read that
/// returns less than before — cannot buy the operator anything.
#[test]
fn a_covered_count_that_goes_backwards_does_not_clear_the_debt() {
    let env = Env::default();
    let p = position(&env, 0, 4);
    // Four payments made before the deposit, then eight due, none made.
    assert_eq!(missed_with(&p, 4, START + MONTH * 7), 8);
    // The reported figure collapses to zero: the debt does not move.
    assert_eq!(missed_with(&p, 0, START + MONTH * 7), 8);
}

#[test]
fn liquidation_events_escalate() {
    assert_eq!(misses_required(3, 1), 3);
    assert_eq!(misses_required(3, 2), 6);
    assert_eq!(misses_required(3, 3), 9);
    assert_eq!(misses_required(1, 3), 3);
}
