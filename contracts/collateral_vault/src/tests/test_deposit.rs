use soroban_sdk::{testutils::Address as _, Address};

use crate::{
    errors::Error,
    splitter::ScheduleConfig,
    tests::helpers::{setup, MONTH, START},
};

#[test]
fn posting_collateral_moves_the_money_and_freezes_the_terms() {
    let s = setup();
    s.post_default_collateral();

    assert_eq!(s.token_client.balance(&s.operator), 1_000_000 - 90_000);
    assert_eq!(s.token_client.balance(&s.vault.address), 90_000);

    let p = s.vault.get_position(&s.pool).unwrap();
    assert_eq!(p.depositor, s.operator);
    assert_eq!(p.token, s.token);
    assert_eq!(p.remaining, 90_000);
    assert_eq!(p.seized, 0);
    assert_eq!(p.miss_threshold, 3);
    assert_eq!(p.events_total, 3);
    assert_eq!(p.events_executed, 0);

    // The schedule the collateral answers for, copied out of the splitter.
    assert_eq!(p.first_distribution_time, START + MONTH);
    assert_eq!(p.interval_seconds, MONTH);
    assert_eq!(p.total_distributions, 12);
    assert_eq!(p.slots_due_at_deposit, 0);
    assert_eq!(p.covered_at_deposit, 0);
}

#[test]
fn one_position_per_pool() {
    let s = setup();
    s.post_default_collateral();
    assert_eq!(
        s.vault
            .try_deposit_collateral(&s.pool, &s.operator, &s.token, &10_000, &3, &3),
        Err(Ok(Error::PositionExists))
    );
}

#[test]
fn the_liquidation_event_count_is_capped_at_three() {
    let s = setup();
    assert_eq!(
        s.vault
            .try_deposit_collateral(&s.pool, &s.operator, &s.token, &90_000, &3, &0),
        Err(Ok(Error::InvalidEventCount))
    );
    assert_eq!(
        s.vault
            .try_deposit_collateral(&s.pool, &s.operator, &s.token, &90_000, &3, &4),
        Err(Ok(Error::InvalidEventCount))
    );
}

#[test]
fn a_threshold_of_zero_would_liquidate_a_pool_that_is_current() {
    let s = setup();
    assert_eq!(
        s.vault
            .try_deposit_collateral(&s.pool, &s.operator, &s.token, &90_000, &0, &3),
        Err(Ok(Error::InvalidMissThreshold))
    );
}

#[test]
fn a_deposit_must_be_a_positive_amount() {
    let s = setup();
    assert_eq!(
        s.vault
            .try_deposit_collateral(&s.pool, &s.operator, &s.token, &0, &3, &3),
        Err(Ok(Error::InvalidAmount))
    );
}

/// Without a schedule on-chain there is no missed payment to point at — the
/// calendar lives in our database, which this contract cannot read and should
/// not be asked to trust.
#[test]
fn a_pool_with_no_on_chain_schedule_cannot_be_backed() {
    let s = setup();
    s.splitter.mock_clear_schedule();
    assert_eq!(
        s.vault
            .try_deposit_collateral(&s.pool, &s.operator, &s.token, &90_000, &3, &3),
        Err(Ok(Error::ScheduleNotUsable))
    );

    s.splitter.mock_set_schedule(&ScheduleConfig {
        enabled: false,
        first_distribution_time: START + MONTH,
        interval_seconds: MONTH,
        total_distributions: 12,
        completed_distributions: 0,
    });
    assert_eq!(
        s.vault
            .try_deposit_collateral(&s.pool, &s.operator, &s.token, &90_000, &3, &3),
        Err(Ok(Error::ScheduleNotUsable))
    );
}

/// Snapshot pools were refused while the payout had no path through them. They
/// are the pools the wizard actually creates, so refusing them meant the vault
/// could back nothing the platform sells. Both halves work there now: misses are
/// read from `last_distribution_time`, which a snapshot round updates like any
/// other, and the seized collateral is delivered by `push_to_pool`.
#[test]
fn snapshot_pools_are_accepted() {
    let s = setup();
    s.splitter.mock_set_require_snapshot(&true);
    s.post_default_collateral();

    assert_eq!(s.vault.get_position(&s.pool).unwrap().deposited, 90_000);
}

#[test]
fn a_top_up_spreads_across_the_events_still_to_come() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(3);
    assert_eq!(s.vault.liquidate(&s.pool), 30_000);

    // Anyone can raise the cover, not only the depositor.
    let friend = Address::generate(&s.env);
    s.token_client.transfer(&s.operator, &friend, &60_000);
    s.vault.top_up(&s.pool, &friend, &60_000);

    let p = s.vault.get_position(&s.pool).unwrap();
    assert_eq!(p.remaining, 120_000);
    // 120,000 over the two events left, not 30,000 fixed at deposit.
    assert_eq!(s.vault.get_next_slice(&s.pool), 60_000);
}
