use soroban_sdk::testutils::Ledger as _;

use crate::{
    errors::Error,
    storage::WITHDRAW_NOTICE_SECONDS,
    tests::helpers::{setup, START},
};

#[test]
fn collateral_comes_back_after_the_notice_period() {
    let s = setup();
    s.post_default_collateral();

    let unlock_at = s.vault.announce_withdraw(&s.pool);
    assert_eq!(unlock_at, START + WITHDRAW_NOTICE_SECONDS);

    assert_eq!(
        s.vault.try_withdraw_collateral(&s.pool),
        Err(Ok(Error::WithdrawNoticeActive))
    );

    s.env.ledger().set_timestamp(unlock_at);
    assert_eq!(s.vault.withdraw_collateral(&s.pool), 90_000);

    assert_eq!(s.token_client.balance(&s.operator), 1_000_000);
    assert_eq!(s.token_client.balance(&s.vault.address), 0);
    assert!(s.vault.get_position(&s.pool).is_none());
}

#[test]
fn there_is_no_exit_without_notice() {
    let s = setup();
    s.post_default_collateral();
    assert_eq!(
        s.vault.try_withdraw_collateral(&s.pool),
        Err(Ok(Error::WithdrawNotAnnounced))
    );
}

#[test]
fn a_pool_in_default_cannot_announce_an_exit() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(3);
    assert_eq!(
        s.vault.try_announce_withdraw(&s.pool),
        Err(Ok(Error::PoolInDefault))
    );
}

/// The notice is a week long and payments fall due inside it. Checking default
/// only at announcement would let an operator schedule their exit for the day
/// before they stop paying.
#[test]
fn falling_behind_during_the_notice_cancels_the_exit() {
    let s = setup();
    s.post_default_collateral();

    s.vault.announce_withdraw(&s.pool);
    s.at_slot(3);

    assert_eq!(
        s.vault.try_withdraw_collateral(&s.pool),
        Err(Ok(Error::PoolInDefault))
    );
}

#[test]
fn a_liquidation_calls_off_a_pending_exit() {
    let s = setup();
    s.post_default_collateral();
    s.vault.announce_withdraw(&s.pool);

    s.at_slot(3);
    s.vault.liquidate(&s.pool);
    assert_eq!(s.vault.get_position(&s.pool).unwrap().withdraw_announced_at, 0);

    // Even once the pool is current again, the clock starts over.
    s.splitter.mock_set_paid_through(&3);
    s.env.ledger().set_timestamp(START + WITHDRAW_NOTICE_SECONDS * 20);
    assert_eq!(
        s.vault.try_withdraw_collateral(&s.pool),
        Err(Ok(Error::WithdrawNotAnnounced))
    );
}

#[test]
fn an_exit_can_be_called_off() {
    let s = setup();
    s.post_default_collateral();
    s.vault.announce_withdraw(&s.pool);
    s.vault.cancel_withdraw(&s.pool);

    s.env.ledger().set_timestamp(START + WITHDRAW_NOTICE_SECONDS);
    assert_eq!(
        s.vault.try_withdraw_collateral(&s.pool),
        Err(Ok(Error::WithdrawNotAnnounced))
    );
}

/// Seized money is the shareholders'. The depositor walking away with the rest
/// does not release it.
#[test]
fn withdrawing_never_returns_what_was_already_seized() {
    let s = setup();
    s.post_default_collateral();

    s.at_slot(3);
    s.vault.liquidate(&s.pool);
    s.splitter.mock_set_paid_through(&3); // back on schedule

    s.vault.announce_withdraw(&s.pool);
    s.env
        .ledger()
        .set_timestamp(START + 3 * 30 * 24 * 3600 + WITHDRAW_NOTICE_SECONDS);
    s.splitter.mock_set_paid_through(&4);

    assert_eq!(s.vault.withdraw_collateral(&s.pool), 60_000);

    let p = s.vault.get_position(&s.pool).unwrap();
    assert_eq!(p.remaining, 0);
    assert_eq!(p.seized, 30_000);
    assert_eq!(s.token_client.balance(&s.vault.address), 30_000);

    // And it still finds its way to the shareholders afterwards.
    s.at_slot(6);
    s.vault.push_to_pool(&s.pool);
    assert_eq!(s.token_client.balance(&s.pool), 30_000);
}
