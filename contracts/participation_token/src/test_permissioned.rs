//! Permissioned trades, token side. The marketplace side lives in
//! `splitter_v2/src/tests/test_permissioned_trades.rs`.

#![cfg(test)]
extern crate std;

use soroban_sdk::{
    testutils::{Address as _, MockAuth, MockAuthInvoke},
    vec, Address, Env, IntoVal, String,
};

use crate::{ParticipationToken, ParticipationTokenClient, PermissionError};

struct Setup<'a> {
    token: ParticipationTokenClient<'a>,
    pool: Address,
    manager: Address,
    holder: Address,
}

fn setup(e: &Env) -> Setup<'_> {
    e.mock_all_auths();
    let pool = Address::generate(e);
    let manager = Address::generate(e);
    let holder = Address::generate(e);
    let token = ParticipationTokenClient::new(e, &e.register(ParticipationToken, ()));
    token.initialize_permissioned(
        &pool,
        &0,
        &String::from_str(e, "Pool Shares"),
        &String::from_str(e, "SHARE"),
        &manager,
    );
    token.mint(&holder, &1000);
    Setup { token, pool, manager, holder }
}

fn refused<T: std::fmt::Debug, E: std::fmt::Debug>(
    r: Result<T, Result<soroban_sdk::Error, E>>,
    want: PermissionError,
) {
    assert_eq!(r.unwrap_err().unwrap(), soroban_sdk::Error::from(want));
}

#[test]
fn unlisted_wallet_cannot_receive() {
    let e = Env::default();
    let s = setup(&e);
    let stranger = Address::generate(&e);

    assert!(!s.token.is_allowed(&stranger));
    refused(s.token.try_transfer(&s.holder, &stranger, &10), PermissionError::RecipientNotAllowed);

    s.token.approve(&s.holder, &stranger, &10, &(e.ledger().sequence() + 100));
    refused(
        s.token.try_transfer_from(&stranger, &s.holder, &stranger, &10),
        PermissionError::RecipientNotAllowed,
    );
    assert_eq!(s.token.balance(&s.holder), 1000);

    s.token.set_allowed(&vec![&e, stranger.clone()], &true);
    s.token.transfer(&s.holder, &stranger, &10);
    assert_eq!(s.token.balance(&stranger), 10);
}

#[test]
fn removed_holder_can_exit_but_not_buy_or_be_minted() {
    let e = Env::default();
    let s = setup(&e);
    s.token.set_allowed(&vec![&e, s.holder.clone()], &false);

    refused(s.token.try_mint(&s.holder, &5), PermissionError::RecipientNotAllowed);
    s.token.transfer(&s.holder, &s.manager, &1000);
    refused(s.token.try_transfer(&s.manager, &s.holder, &1), PermissionError::RecipientNotAllowed);
}

#[test]
fn pool_is_always_allowed_for_escrow() {
    let e = Env::default();
    let s = setup(&e);
    s.token.transfer(&s.holder, &s.pool, &400);
    assert_eq!(s.token.balance(&s.pool), 400);
}

#[test]
#[should_panic(expected = "Auth")]
fn a_stranger_cannot_list_itself() {
    let e = Env::default();
    let s = setup(&e);
    let stranger = Address::generate(&e);
    let accounts = vec![&e, stranger.clone()];
    s.token
        .mock_auths(&[MockAuth {
            address: &stranger,
            invoke: &MockAuthInvoke {
                contract: &s.token.address,
                fn_name: "set_allowed",
                args: (accounts.clone(), true).into_val(&e),
                sub_invokes: &[],
            },
        }])
        .set_allowed(&accounts, &true);
}

#[test]
fn manager_handover() {
    let e = Env::default();
    let s = setup(&e);
    let next = Address::generate(&e);
    s.token.set_manager(&next);
    assert_eq!(s.token.manager(), Some(next.clone()));
    s.token.set_allowed(&vec![&e, Address::generate(&e)], &true);
    assert_eq!(e.auths()[0].0, next);
}

#[test]
fn open_token_stays_open_forever() {
    let e = Env::default();
    e.mock_all_auths();
    let (pool, a, b) = (Address::generate(&e), Address::generate(&e), Address::generate(&e));
    let token = ParticipationTokenClient::new(&e, &e.register(ParticipationToken, ()));
    let n = String::from_str(&e, "Pool Shares");
    token.initialize(&pool, &0, &n, &n);
    token.mint(&a, &10);
    token.transfer(&a, &b, &10);

    assert_eq!(token.manager(), None);
    assert!(token.is_allowed(&a));
    refused(token.try_set_allowed(&vec![&e, a.clone()], &false), PermissionError::NotPermissioned);
    refused(token.try_set_manager(&a), PermissionError::NotPermissioned);
    assert!(token.try_initialize_permissioned(&pool, &0, &n, &n, &a).is_err());
}
