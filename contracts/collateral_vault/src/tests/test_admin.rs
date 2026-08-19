use soroban_sdk::{testutils::Address as _, Address, Env};

use crate::{
    contract::{CollateralVault, CollateralVaultClient},
    errors::Error,
    tests::helpers::setup,
};

#[test]
fn initialize_only_once() {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(CollateralVault, ());
    let vault = CollateralVaultClient::new(&env, &id);
    let admin = Address::generate(&env);

    vault.initialize(&admin);
    assert_eq!(vault.get_admin(), admin);
    assert_eq!(
        vault.try_initialize(&admin),
        Err(Ok(Error::AlreadyInitialized))
    );
}

#[test]
fn admin_transfer_takes_two_steps() {
    let s = setup();
    let next = Address::generate(&s.env);

    s.vault.propose_admin(&next);
    assert_eq!(s.vault.get_admin(), s.admin);

    s.vault.accept_admin();
    assert_eq!(s.vault.get_admin(), next);

    assert_eq!(s.vault.try_accept_admin(), Err(Ok(Error::NoPendingAdmin)));
}

#[test]
fn the_allow_list_gates_deposits() {
    let s = setup();
    let other = Address::generate(&s.env);
    assert!(s.vault.is_token_allowed(&s.token));
    assert!(!s.vault.is_token_allowed(&other));

    s.vault.set_token_allowed(&s.token, &false);
    assert!(!s.vault.is_token_allowed(&s.token));
    assert_eq!(
        s.vault
            .try_deposit_collateral(&s.pool, &s.operator, &s.token, &90_000, &3, &3),
        Err(Ok(Error::TokenNotAllowed))
    );
}

/// De-listing a token is a decision about new business. Money already posted
/// keeps backing the promise it was posted against.
#[test]
fn delisting_a_token_leaves_existing_positions_alone() {
    let s = setup();
    s.post_default_collateral();

    s.vault.set_token_allowed(&s.token, &false);

    s.at_slot(3);
    assert!(s.vault.is_liquidatable(&s.pool));
    assert_eq!(s.vault.liquidate(&s.pool), 30_000);
}
