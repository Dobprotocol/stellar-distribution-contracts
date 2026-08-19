use soroban_sdk::BytesN;

use crate::{
    errors::Error,
    splitter::ScheduleConfig,
    tests::helpers::{setup, MONTH, START},
};

#[test]
fn a_pool_that_is_current_cannot_be_touched() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(1); // first payment due today
    assert_eq!(s.vault.get_missed(&s.pool), 1);
    assert!(!s.vault.is_liquidatable(&s.pool));
    assert_eq!(s.vault.get_misses_until_next(&s.pool), 2);
    assert_eq!(s.vault.try_liquidate(&s.pool), Err(Ok(Error::NotLiquidatable)));

    s.at_slot(2);
    assert_eq!(s.vault.get_missed(&s.pool), 2);
    assert_eq!(s.vault.try_liquidate(&s.pool), Err(Ok(Error::NotLiquidatable)));
}

#[test]
fn the_third_missed_payment_unlocks_a_third_of_the_collateral() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(3);
    assert_eq!(s.vault.get_missed(&s.pool), 3);
    assert!(s.vault.is_liquidatable(&s.pool));
    assert_eq!(s.vault.get_next_slice(&s.pool), 30_000);

    assert_eq!(s.vault.liquidate(&s.pool), 30_000);

    let p = s.vault.get_position(&s.pool).unwrap();
    assert_eq!(p.remaining, 60_000);
    assert_eq!(p.seized, 30_000);
    assert_eq!(p.events_executed, 1);

    // Seizing is not a licence to keep seizing: the next slice is six misses away.
    assert!(!s.vault.is_liquidatable(&s.pool));
    assert_eq!(s.vault.get_misses_until_next(&s.pool), 3);
}

/// The point of escalating rather than charging everything at once: an operator
/// who gets back on schedule stops losing money.
#[test]
fn catching_up_stops_the_bleeding() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(3);
    s.vault.liquidate(&s.pool);

    // Three payments made — the pool is current again.
    s.splitter.mock_set_paid_through(&3);
    assert_eq!(s.vault.get_missed(&s.pool), 0);

    // And stays out of reach for the rest of the schedule while it keeps paying.
    for n in 4..=9u64 {
        s.at_slot(n);
        s.splitter.mock_set_paid_through(&(n as u32));
        assert!(!s.vault.is_liquidatable(&s.pool));
    }

    let p = s.vault.get_position(&s.pool).unwrap();
    assert_eq!(p.remaining, 60_000);
    assert_eq!(p.events_executed, 1);
}

#[test]
fn a_pool_that_never_pays_loses_the_collateral_in_three_steps() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(3);
    assert_eq!(s.vault.liquidate(&s.pool), 30_000);

    s.at_slot(6);
    assert_eq!(s.vault.liquidate(&s.pool), 30_000);

    s.at_slot(9);
    assert_eq!(s.vault.liquidate(&s.pool), 30_000);

    let p = s.vault.get_position(&s.pool).unwrap();
    assert_eq!(p.remaining, 0);
    assert_eq!(p.seized, 90_000);
    assert_eq!(p.events_executed, 3);

    s.at_slot(12);
    assert_eq!(
        s.vault.try_liquidate(&s.pool),
        Err(Ok(Error::AllEventsExecuted))
    );
}

/// The operator is the pool's admin. If the vault read the schedule live, one
/// call to `disable_schedule()` would erase every missed payment and the
/// collateral would be safe forever. It reads the frozen copy instead.
#[test]
fn switching_the_schedule_off_does_not_erase_the_default() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(3);
    s.splitter.mock_set_enabled(&false);

    assert_eq!(s.vault.get_missed(&s.pool), 3);
    assert_eq!(s.vault.liquidate(&s.pool), 30_000);
}

/// Same trick, other direction. The operator cannot make the arrears smaller by
/// rewriting the calendar: the position measures against the schedule frozen at
/// deposit, and the only thing that clears a miss is actually distributing.
#[test]
fn restarting_the_schedule_does_not_erase_the_default() {
    let s = setup();
    s.post_default_collateral();
    s.splitter.mock_set_paid_through(&2);

    s.at_slot(5); // five due, two paid
    assert_eq!(s.vault.get_missed(&s.pool), 3);

    // A brand-new calendar on the splitter — later start, longer interval, the
    // counter back to zero. The vault is still looking at the old one.
    s.splitter.mock_set_schedule(&ScheduleConfig {
        enabled: true,
        first_distribution_time: START + MONTH * 100,
        interval_seconds: MONTH * 12,
        total_distributions: 12,
        completed_distributions: 0,
    });
    assert_eq!(s.vault.get_missed(&s.pool), 3);
    assert!(s.vault.is_liquidatable(&s.pool));
}

/// On a snapshot pool the round needs a Merkle root nothing on-chain can build,
/// so the permissionless push delivers the money and stops there — it does not
/// pretend to have distributed it. What it must not do is leave the collateral
/// with the operator.
#[test]
fn a_snapshot_pool_gets_the_collateral_even_without_the_round() {
    let s = setup();
    s.splitter.mock_set_require_snapshot(&true);
    s.post_default_collateral();

    s.at_slot(3);
    s.vault.liquidate(&s.pool);
    assert_eq!(s.vault.push_to_pool(&s.pool), None);

    assert_eq!(s.token_client.balance(&s.pool), 30_000);
    assert_eq!(s.vault.get_position(&s.pool).unwrap().seized, 0);
}

/// And the admin door pays it out in one signature.
#[test]
fn the_snapshot_door_opens_the_round() {
    let s = setup();
    s.splitter.mock_set_require_snapshot(&true);
    s.post_default_collateral();

    s.at_slot(3);
    s.vault.liquidate(&s.pool);
    s.vault
        .push_to_pool_snapshot(&s.pool, &BytesN::from_array(&s.env, &[7u8; 32]));

    assert_eq!(s.token_client.balance(&s.pool), 30_000);
    assert_eq!(s.vault.get_position(&s.pool).unwrap().seized, 0);
    // The round moved the clock, so the cuota counts as covered.
    assert_eq!(s.vault.get_missed(&s.pool), 0);
}

#[test]
fn seized_collateral_reaches_the_pool_as_a_distribution() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(3);
    s.vault.liquidate(&s.pool);
    s.vault.push_to_pool(&s.pool);

    assert_eq!(s.token_client.balance(&s.pool), 30_000);
    assert_eq!(s.token_client.balance(&s.vault.address), 60_000);
    assert_eq!(s.vault.get_position(&s.pool).unwrap().seized, 0);

    // The distribution the operator skipped is now on the books.
    assert_eq!(
        s.splitter.get_schedule().unwrap().completed_distributions,
        1
    );

    assert_eq!(
        s.vault.try_push_to_pool(&s.pool),
        Err(Ok(Error::NothingToPush))
    );
}

/// Seizure and payout are separate calls so that a splitter which refuses the
/// distribution cannot also protect the collateral. The money is already out of
/// the operator's hands; the payout just waits, and anyone can retry it.
#[test]
fn a_splitter_that_refuses_the_payout_keeps_the_money_in_the_vault() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(3);
    s.vault.liquidate(&s.pool);

    s.splitter.mock_set_fail_trigger(&true);
    assert!(s.vault.try_push_to_pool(&s.pool).is_err());

    // Nothing moved, and the seizure still stands.
    assert_eq!(s.token_client.balance(&s.pool), 0);
    assert_eq!(s.token_client.balance(&s.vault.address), 90_000);
    assert_eq!(s.vault.get_position(&s.pool).unwrap().seized, 30_000);

    s.splitter.mock_set_fail_trigger(&false);
    s.vault.push_to_pool(&s.pool);
    assert_eq!(s.token_client.balance(&s.pool), 30_000);
}

/// Once the schedule has run out, `trigger_scheduled_distribution` has no slot
/// left to fill. The admin-signed door is what gets the last slice paid.
#[test]
fn a_finished_schedule_still_has_a_way_to_pay_out() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(3);
    s.vault.liquidate(&s.pool);

    s.splitter.mock_set_completed(&12); // schedule exhausted
    assert!(s.vault.try_push_to_pool(&s.pool).is_err());

    s.vault.push_to_pool_admin(&s.pool);
    assert_eq!(s.token_client.balance(&s.pool), 30_000);
    assert_eq!(s.vault.get_position(&s.pool).unwrap().seized, 0);
}
