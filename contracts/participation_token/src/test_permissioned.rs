//! Permissioned trades, token side. The marketplace side lives in
//! `splitter_v2/src/tests/test_permissioned_trades.rs`.

#![cfg(test)]
extern crate std;

use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Ledger, MockAuth, MockAuthInvoke},
    token::{StellarAssetClient, TokenClient},
    vec, Address, Env, IntoVal, String, Symbol,
};

use crate::{
    permissions::{DAY, MAX_LOTS},
    Backing, DataKey, ParticipationToken, ParticipationTokenClient, PermissionError, Rules,
    MAX_APPROVALS, MAX_LOCKUP, NO_EXPIRY,
};

struct Setup<'a> {
    token: ParticipationTokenClient<'a>,
    pool: Address,
    manager: Address,
    holder: Address,
}

fn rules(lockup: u64, max_holders: u32) -> Rules {
    Rules { regime: symbol_short!("us_regd"), lockup, max_holders }
}

fn create<'a>(
    e: &Env,
    pool: &Address,
    manager: &Address,
    rules: &Rules,
    backing: &Option<Backing>,
) -> ParticipationTokenClient<'a> {
    let name = String::from_str(e, "Pool Shares");
    let args = (
        pool.clone(),
        0u32,
        name.clone(),
        name,
        Some(manager.clone()),
        Some(rules.clone()),
        backing.clone(),
    );
    ParticipationTokenClient::new(e, &e.register(ParticipationToken, args))
}

fn create_open<'a>(e: &Env, pool: &Address) -> ParticipationTokenClient<'a> {
    let name = String::from_str(e, "Pool Shares");
    let args =
        (pool.clone(), 0u32, name.clone(), name, None::<Address>, None::<Rules>, None::<Backing>);
    ParticipationTokenClient::new(e, &e.register(ParticipationToken, args))
}

fn setup_with(e: &Env, lockup: u64, max_holders: u32) -> Setup<'_> {
    e.mock_all_auths();
    e.ledger().set_timestamp(1_000 * DAY);
    let pool = Address::generate(e);
    let manager = Address::generate(e);
    let holder = Address::generate(e);
    let token = create(e, &pool, &manager, &rules(lockup, max_holders), &None);
    token.mint(&holder, &1000);
    Setup { token, pool, manager, holder }
}

fn setup(e: &Env) -> Setup<'_> {
    setup_with(e, 0, 0)
}

impl Setup<'_> {
    fn approve(&self, account: &Address, until: u64) {
        self.token.set_approval(&self.manager, &vec![&self.token.env, account.clone()], &until);
    }

    fn approved(&self) -> Address {
        let account = Address::generate(&self.token.env);
        self.approve(&account, NO_EXPIRY);
        account
    }
}

fn refused<T: std::fmt::Debug, E: std::fmt::Debug>(
    r: Result<T, Result<soroban_sdk::Error, E>>,
    want: PermissionError,
) {
    assert_eq!(r.unwrap_err().unwrap(), soroban_sdk::Error::from(want));
}

// ── Who may receive ─────────────────────────────────────────────────────────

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

    s.approve(&stranger, NO_EXPIRY);
    s.token.transfer(&s.holder, &stranger, &10);
    assert_eq!(s.token.balance(&stranger), 10);
}

#[test]
fn approval_expires_but_the_holder_can_still_sell() {
    let e = Env::default();
    let s = setup(&e);
    let a = Address::generate(&e);
    let until = e.ledger().timestamp() + 10 * DAY;
    s.approve(&a, until);
    s.token.transfer(&s.holder, &a, &10);

    e.ledger().set_timestamp(until);
    assert!(s.token.is_allowed(&a));
    e.ledger().set_timestamp(until + 1);
    assert!(!s.token.is_allowed(&a));
    refused(s.token.try_transfer(&s.holder, &a, &10), PermissionError::RecipientNotAllowed);
    s.token.transfer(&a, &s.holder, &10);
}

#[test]
fn removed_holder_can_exit_but_not_buy_or_be_minted() {
    let e = Env::default();
    let s = setup(&e);
    s.approve(&s.holder, 0);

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
fn only_the_manager_and_distributors_approve() {
    let e = Env::default();
    let s = setup(&e);
    let (d1, d2, client) = (Address::generate(&e), Address::generate(&e), Address::generate(&e));
    let accounts = vec![&e, client.clone()];

    refused(s.token.try_set_approval(&d1, &accounts, &NO_EXPIRY), PermissionError::NotDistributor);
    s.token.set_distributor(&d1, &true);
    s.token.set_distributor(&d2, &true);
    s.token.set_approval(&d1, &accounts, &NO_EXPIRY);
    assert_eq!(s.token.approval(&client).unwrap().by, d1);

    // Nobody but the issuer can touch what another distributor decided.
    refused(s.token.try_set_approval(&d2, &accounts, &0), PermissionError::NotYourApproval);
    s.approve(&client, 0);
    refused(s.token.try_set_approval(&d1, &accounts, &NO_EXPIRY), PermissionError::NotYourApproval);

    s.token.set_distributor(&d1, &false);
    refused(
        s.token.try_set_approval(&d1, &vec![&e, d1.clone()], &0),
        PermissionError::NotDistributor,
    );
    refused(s.token.try_set_distributor(&s.manager, &false), PermissionError::ManagerIsDistributor);
}

#[test]
#[should_panic(expected = "Auth")]
fn naming_the_manager_as_operator_needs_its_signature() {
    let e = Env::default();
    let s = setup(&e);
    let stranger = Address::generate(&e);
    let accounts = vec![&e, stranger.clone()];
    s.token
        .mock_auths(&[MockAuth {
            address: &stranger,
            invoke: &MockAuthInvoke {
                contract: &s.token.address,
                fn_name: "set_approval",
                args: (s.manager.clone(), accounts.clone(), NO_EXPIRY).into_val(&e),
                sub_invokes: &[],
            },
        }])
        .set_approval(&s.manager, &accounts, &NO_EXPIRY);
}

#[test]
fn manager_handover() {
    let e = Env::default();
    let s = setup(&e);
    let next = Address::generate(&e);
    s.token.set_manager(&next);
    assert_eq!(s.token.manager(), Some(next.clone()));
    assert!(s.token.is_distributor(&next) && !s.token.is_distributor(&s.manager));
    let accounts = vec![&e, Address::generate(&e)];
    refused(
        s.token.try_set_approval(&s.manager, &accounts, &NO_EXPIRY),
        PermissionError::NotDistributor,
    );
    s.token.set_approval(&next, &accounts, &NO_EXPIRY);
}

// ── Lockup ──────────────────────────────────────────────────────────────────

#[test]
fn what_the_issuer_sells_is_locked_and_resales_are_not() {
    let e = Env::default();
    let s = setup_with(&e, 365 * DAY, 0);
    let (a, b) = (s.approved(), s.approved());
    assert_eq!(s.token.locked_of(&s.holder), 1000);
    refused(s.token.try_transfer(&s.holder, &a, &1), PermissionError::SharesLocked);
    refused(s.token.try_transfer(&s.holder, &s.pool, &1), PermissionError::SharesLocked);
    refused(s.token.try_burn(&s.holder, &1), PermissionError::SharesLocked);

    e.ledger().set_timestamp((1_000 + 364) * DAY);
    refused(s.token.try_transfer(&s.holder, &a, &1), PermissionError::SharesLocked);
    e.ledger().set_timestamp((1_000 + 365) * DAY);
    s.token.transfer(&s.holder, &a, &600);
    assert_eq!(s.token.locked_of(&a), 0);
    s.token.transfer(&a, &b, &600);
}

#[test]
fn a_new_purchase_does_not_relock_the_old_shares() {
    let e = Env::default();
    let s = setup_with(&e, 10 * DAY, 0);
    e.ledger().set_timestamp(1_005 * DAY);
    s.token.mint(&s.holder, &50);
    e.ledger().set_timestamp(1_010 * DAY);
    assert_eq!(s.token.locked_of(&s.holder), 50);
    let a = s.approved();
    refused(s.token.try_transfer(&s.holder, &a, &1001), PermissionError::SharesLocked);
    s.token.transfer(&s.holder, &a, &1000);
}

#[test]
fn a_marketplace_purchase_is_locked_and_a_cancelled_listing_is_not() {
    let e = Env::default();
    let s = setup_with(&e, 10 * DAY, 0);
    let buyer = s.approved();
    e.ledger().set_timestamp(1_010 * DAY);

    // Lists 400; 150 are sold and 250 come back.
    s.token.transfer(&s.holder, &s.pool, &400);
    s.token.transfer(&s.pool, &buyer, &150);
    s.token.transfer(&s.pool, &s.holder, &250);
    assert_eq!(s.token.locked_of(&buyer), 150);
    assert_eq!(s.token.locked_of(&s.holder), 0);

    // Listing more does not carry the credit of the previous listing.
    s.token.transfer(&s.holder, &s.pool, &100);
    s.token.transfer(&s.pool, &s.holder, &100);
    s.token.mint(&s.pool, &500);
    s.token.transfer(&s.pool, &s.holder, &500);
    assert_eq!(s.token.locked_of(&s.holder), 500);
}

#[test]
fn many_purchases_stay_in_a_bounded_number_of_lots() {
    let e = Env::default();
    let s = setup_with(&e, 365 * DAY, 0);
    let a = s.approved();
    let extra = 5;
    for day in 0..(MAX_LOTS + extra) as u64 {
        e.ledger().set_timestamp((1_000 + day) * DAY);
        s.token.mint(&a, &1);
    }
    assert_eq!(s.token.locked_of(&a), (MAX_LOTS + extra) as i128);
    // The oldest ones still unlock on time; the overflow waits for the newest.
    e.ledger().set_timestamp((1_000 + 365 + MAX_LOTS as u64 - 2) * DAY);
    assert_eq!(s.token.locked_of(&a), extra as i128 + 1);
    e.ledger().set_timestamp((1_000 + 365 + (MAX_LOTS + extra) as u64) * DAY);
    assert_eq!(s.token.locked_of(&a), 0);
}

#[test]
fn the_pool_admin_can_take_locked_shares_back() {
    let e = Env::default();
    let s = setup_with(&e, 10 * DAY, 0);
    s.token.clawback(&s.holder, &400);
    assert_eq!(s.token.locked_of(&s.holder), 600);
    assert_eq!(s.token.holder_count(), 1);
    s.token.clawback(&s.holder, &600);
    assert_eq!(s.token.holder_count(), 0);
}

// ── Limit of investors ──────────────────────────────────────────────────────

#[test]
fn the_limit_of_investors_holds_on_every_path() {
    let e = Env::default();
    let s = setup_with(&e, 0, 3);
    let (a, b) = (s.approved(), s.approved());
    // The pool holds without taking a place; the manager takes one (M-2 a).
    s.token.mint(&s.manager, &100);
    assert_eq!(s.token.holder_count(), 2);
    s.token.transfer(&s.manager, &s.holder, &100);
    assert_eq!(s.token.holder_count(), 1);
    s.token.transfer(&s.holder, &s.pool, &100);
    s.token.transfer(&s.holder, &s.manager, &100);
    s.token.transfer(&s.holder, &a, &100);
    assert_eq!(s.token.holder_count(), 3);

    refused(s.token.try_transfer(&s.holder, &b, &1), PermissionError::TooManyHolders);
    refused(s.token.try_mint(&b, &1), PermissionError::TooManyHolders);
    refused(s.token.try_transfer(&s.pool, &b, &1), PermissionError::TooManyHolders);
    s.token.transfer(&s.holder, &b, &0);

    // Selling everything hands the place over.
    s.token.transfer(&a, &b, &100);
    assert_eq!(s.token.holder_count(), 3);
    s.token.transfer(&b, &b, &100);
    assert_eq!(s.token.holder_count(), 3);

    // Naming or removing a distributor does not move the count (M-2 a).
    s.token.set_distributor(&b, &true);
    assert_eq!(s.token.holder_count(), 3);
    s.token.set_distributor(&b, &false);
    s.token.set_distributor(&b, &false);
    assert_eq!(s.token.holder_count(), 3);
}

// ── Wrapping a token that already exists ────────────────────────────────────

struct Wrapped<'a> {
    s: Setup<'a>,
    asset: TokenClient<'a>,
    asset_admin: StellarAssetClient<'a>,
}

/// 1000 shares of 5 units each: 700 for the manager, 300 for a holder.
fn wrapped(e: &Env) -> Wrapped<'_> {
    e.mock_all_auths();
    let (pool, manager, holder) =
        (Address::generate(e), Address::generate(e), Address::generate(e));
    let id = e.register_stellar_asset_contract_v2(Address::generate(e)).address();
    let (asset, asset_admin) = (TokenClient::new(e, &id), StellarAssetClient::new(e, &id));
    asset_admin.mint(&manager, &10_000);
    let backing = Some(Backing { underlying: id, lot_size: 5 });
    let token = create(e, &pool, &manager, &rules(0, 0), &backing);

    asset.transfer(&manager, &token.address, &4_999);
    token.mint(&manager, &700);
    refused(token.try_mint(&holder, &300), PermissionError::NotBacked);
    asset.transfer(&manager, &token.address, &1);
    token.mint(&holder, &300);
    Wrapped { s: Setup { token, pool, manager, holder }, asset, asset_admin }
}

#[test]
fn redeeming_returns_the_original_token() {
    let e = Env::default();
    let w = wrapped(&e);
    let t = &w.s.token;
    refused(t.try_unwrap(&w.s.holder, &1), PermissionError::RedemptionsClosed);
    t.unwrap(&w.s.manager, &200);
    assert_eq!(w.asset.balance(&w.s.manager), 6_000);

    t.set_redemptions_open(&true);
    t.unwrap(&w.s.holder, &300);
    assert_eq!(w.asset.balance(&w.s.holder), 1_500);
    assert_eq!(t.total_supply(), 500);
    assert_eq!(w.asset.balance(&t.address), 2_500);
    // Burning would lose the original token for good.
    refused(t.try_burn(&w.s.manager, &1), PermissionError::UseUnwrap);
    assert!(t.try_unwrap(&w.s.manager, &501).is_err());
}

#[test]
fn shares_are_wrapped_again_only_up_to_the_pool_total() {
    let e = Env::default();
    let w = wrapped(&e);
    let t = &w.s.token;
    refused(t.try_wrap(&w.s.holder, &1), PermissionError::AbovePoolTotal);
    t.unwrap(&w.s.manager, &200);
    refused(t.try_wrap(&w.s.holder, &201), PermissionError::AbovePoolTotal);
    refused(t.try_wrap(&Address::generate(&e), &200), PermissionError::RecipientNotAllowed);
    t.wrap(&w.s.holder, &200);
    assert_eq!(t.balance(&w.s.holder), 500);
    assert_eq!(t.total_supply(), 1_000);
    assert_eq!(w.asset.balance(&t.address), 5_000);
}

#[test]
fn locked_shares_cannot_be_redeemed() {
    let e = Env::default();
    e.mock_all_auths();
    let (pool, manager, holder) =
        (Address::generate(&e), Address::generate(&e), Address::generate(&e));
    let id = e.register_stellar_asset_contract_v2(Address::generate(&e)).address();
    let backing = Some(Backing { underlying: id.clone(), lot_size: 1 });
    let token = create(&e, &pool, &manager, &rules(DAY, 0), &backing);
    StellarAssetClient::new(&e, &id).mint(&token.address, &10);
    token.mint(&holder, &10);
    token.set_redemptions_open(&true);
    refused(token.try_unwrap(&holder, &1), PermissionError::SharesLocked);
    e.ledger().set_timestamp(3 * DAY);
    token.unwrap(&holder, &10);
}

#[test]
fn sweep_never_touches_the_backing() {
    let e = Env::default();
    let w = wrapped(&e);
    let t = &w.s.token;
    refused(t.try_sweep(&w.asset.address), PermissionError::NothingToSweep);
    w.asset_admin.mint(&t.address, &40);
    assert_eq!(t.sweep(&w.asset.address), 40);
    assert_eq!(w.asset.balance(&t.address), 5_000);

    let other = e.register_stellar_asset_contract_v2(Address::generate(&e)).address();
    StellarAssetClient::new(&e, &other).mint(&t.address, &7);
    assert_eq!(t.sweep(&other), 7);
    let _ = &w.s.pool;
}

// ── Creation ────────────────────────────────────────────────────────────────

#[test]
fn valid_rules_are_set_in_the_deploy() {
    let e = Env::default();
    e.mock_all_auths();
    let a = Address::generate(&e);
    let regime = Symbol::new(&e, "us_reg_d_506c_accredited");
    let r = Rules { regime: regime.clone(), lockup: MAX_LOCKUP, max_holders: 1 };
    let token = create(&e, &a, &a, &r, &None);
    assert_eq!(token.rules().unwrap().regime, regime);
    assert_eq!(token.manager(), Some(a.clone()));
    assert!(token.is_distributor(&a));
}

#[test]
#[should_panic(expected = "Error(Contract, #105)")]
fn a_lockup_too_long_is_refused() {
    let e = Env::default();
    let a = Address::generate(&e);
    create(&e, &a, &a, &rules(MAX_LOCKUP + 1, 0), &None);
}

#[test]
#[should_panic(expected = "Error(Contract, #105)")]
fn an_empty_lot_is_refused() {
    let e = Env::default();
    let a = Address::generate(&e);
    create(&e, &a, &a, &rules(0, 0), &Some(Backing { underlying: a.clone(), lot_size: 0 }));
}

/// Rules without a manager would be a permissioned token nobody manages.
#[test]
#[should_panic(expected = "Error(Contract, #105)")]
fn rules_need_a_manager() {
    let e = Env::default();
    let a = Address::generate(&e);
    let n = String::from_str(&e, "Pool Shares");
    let args = (a, 0u32, n.clone(), n, None::<Address>, Some(rules(0, 0)), None::<Backing>);
    e.register(ParticipationToken, args);
}

#[test]
#[should_panic(expected = "Error(Contract, #105)")]
fn a_backing_needs_rules() {
    let e = Env::default();
    let a = Address::generate(&e);
    let n = String::from_str(&e, "Pool Shares");
    let backing = Some(Backing { underlying: a.clone(), lot_size: 1 });
    e.register(
        ParticipationToken,
        (a, 0u32, n.clone(), n, None::<Address>, None::<Rules>, backing),
    );
}

#[test]
fn open_token_stays_open_forever() {
    let e = Env::default();
    e.mock_all_auths();
    let (pool, a, b) = (Address::generate(&e), Address::generate(&e), Address::generate(&e));
    let token = create_open(&e, &pool);
    token.mint(&a, &10);
    token.transfer(&a, &b, &10);
    token.burn(&b, &1);

    assert_eq!(token.manager(), None);
    assert_eq!(token.rules(), None);
    assert!(token.is_allowed(&a));
    refused(token.try_set_approval(&a, &vec![&e, a.clone()], &0), PermissionError::NotPermissioned);
    refused(token.try_set_manager(&a), PermissionError::NotPermissioned);
    refused(token.try_sweep(&a), PermissionError::NotPermissioned);
    // There is no `initialize` left to call: what the deploy set is final.
}

// ── AUDIT 2026-12 (sessions-claude-cli/2026-12-17_auditoria-permissioned-pools.md) ──
//
// The first three were PoCs that passed against 04bd42b; they now demand the fix.

/// M-2 (a). Was `poc_audit_distributors_escape_max_holders`: ten distributors
/// held shares while `holder_count` stayed at 1 with `max_holders = 1`.
#[test]
fn audit_m2_distributors_count_for_max_holders() {
    let e = Env::default();
    let s = setup_with(&e, 0, 1);
    let a = s.approved();
    refused(s.token.try_transfer(&s.holder, &a, &10), PermissionError::TooManyHolders);
    let d = Address::generate(&e);
    s.token.set_distributor(&d, &true);
    refused(s.token.try_mint(&d, &5), PermissionError::TooManyHolders);
    refused(s.token.try_transfer(&s.holder, &d, &5), PermissionError::TooManyHolders);
    refused(s.token.try_mint(&s.manager, &5), PermissionError::TooManyHolders);
    assert_eq!(s.token.holder_count(), 1);

    // A holder named distributor keeps its place, and the place is still taken.
    s.token.set_distributor(&s.holder, &true);
    assert_eq!(s.token.holder_count(), 1);
    refused(s.token.try_transfer(&s.holder, &d, &5), PermissionError::TooManyHolders);
    // Selling everything frees it, whoever sells.
    s.token.transfer(&s.holder, &d, &1000);
    assert_eq!(s.token.holder_count(), 1);
}

/// M-2 (b). Was `poc_audit_distributor_frees_an_investors_lockup`: naming the
/// investor distributor let it move its 1000 locked shares.
#[test]
fn audit_m2_naming_a_distributor_keeps_its_lockup() {
    let e = Env::default();
    let s = setup_with(&e, 365 * DAY, 0);
    let other = Address::generate(&e);
    s.token.set_distributor(&other, &true);
    refused(s.token.try_transfer(&s.holder, &other, &1), PermissionError::SharesLocked);

    s.token.set_distributor(&s.holder, &true);
    assert_eq!(s.token.locked_of(&s.holder), 1000);
    refused(s.token.try_transfer(&s.holder, &other, &1), PermissionError::SharesLocked);
    refused(s.token.try_transfer(&s.holder, &s.pool, &1), PermissionError::SharesLocked);
    refused(s.token.try_burn(&s.holder, &1), PermissionError::SharesLocked);

    // What a distributor receives is not locked, what it hands out is.
    s.token.mint(&other, &300);
    assert_eq!(s.token.locked_of(&other), 0);
    let investor = s.approved();
    s.token.transfer(&other, &investor, &100);
    assert_eq!(s.token.locked_of(&investor), 100);

    // Its old lots end on their own date, distributor or not.
    e.ledger().set_timestamp((1_000 + 365) * DAY);
    assert_eq!(s.token.locked_of(&s.holder), 0);
    s.token.transfer(&s.holder, &other, &1000);
}

/// M-2 (c). Removing a distributor can never leave more holders than the limit:
/// they always counted, so the count does not jump when one is removed.
#[test]
fn audit_m2_removing_a_distributor_never_breaks_the_limit() {
    let e = Env::default();
    let s = setup_with(&e, 0, 2);
    let d = Address::generate(&e);
    s.token.set_distributor(&d, &true);
    s.token.mint(&d, &50);
    assert_eq!(s.token.holder_count(), 2);
    // The pool's mint approves the wallet, and the limit still stops it.
    refused(s.token.try_mint(&Address::generate(&e), &1), PermissionError::TooManyHolders);
    let third = s.approved();
    refused(s.token.try_transfer(&d, &third, &1), PermissionError::TooManyHolders);
    s.token.set_distributor(&d, &false);
    assert_eq!(s.token.holder_count(), 2);
    refused(s.token.try_transfer(&s.holder, &third, &1), PermissionError::TooManyHolders);
}

/// B-3. The approvals a distributor gave die with it; the issuer's survive a
/// handover of the manager.
#[test]
fn audit_b3_disabling_a_distributor_voids_its_approvals() {
    let e = Env::default();
    let s = setup(&e);
    let (d, client) = (Address::generate(&e), Address::generate(&e));
    s.token.set_distributor(&d, &true);
    s.token.set_approval(&d, &vec![&e, client.clone()], &NO_EXPIRY);
    assert!(s.token.is_allowed(&client));
    s.token.transfer(&s.holder, &client, &10);

    s.token.set_distributor(&d, &false);
    assert!(!s.token.is_allowed(&client));
    refused(s.token.try_transfer(&s.holder, &client, &10), PermissionError::RecipientNotAllowed);
    refused(s.token.try_mint(&client, &10), PermissionError::RecipientNotAllowed);
    // It can still leave with what it has.
    s.token.transfer(&client, &s.holder, &10);
    // The issuer takes the wallet over.
    s.approve(&client, NO_EXPIRY);
    s.token.transfer(&s.holder, &client, &10);

    // A new manager keeps the old one's approvals (the cap table among them).
    let next = Address::generate(&e);
    s.token.set_manager(&next);
    assert!(s.token.is_allowed(&s.holder) && s.token.is_allowed(&client));
    s.token.transfer(&client, &s.holder, &10);
}

/// B-5. A count out of step with the balances is refused with its own error
/// instead of an overflow panic. Was `poc_audit_holder_count_underflow_panics`
/// (control: no public path desyncs it); the desync is forced in storage here.
#[test]
fn audit_b5_holder_count_out_of_sync_is_an_error() {
    let e = Env::default();
    let s = setup_with(&e, 0, 0);
    s.token.burn(&s.holder, &400);
    assert_eq!(s.token.holder_count(), 1);
    s.token.clawback(&s.holder, &100);
    assert_eq!(s.token.holder_count(), 1);

    e.as_contract(&s.token.address, || e.storage().instance().set(&DataKey::HolderCount, &0u32));
    let a = s.approved();
    refused(s.token.try_transfer(&s.holder, &a, &500), PermissionError::HolderCountOutOfSync);
    refused(s.token.try_burn(&s.holder, &500), PermissionError::HolderCountOutOfSync);
    refused(s.token.try_clawback(&s.holder, &500), PermissionError::HolderCountOutOfSync);
    e.as_contract(&s.token.address, || e.storage().instance().set(&DataKey::HolderCount, &1u32));
    s.token.burn(&s.holder, &500);
    assert_eq!(s.token.holder_count(), 0);
}

/// B-6. No approval born expired and no batch bigger than the back-end's.
#[test]
fn audit_b6_set_approval_checks_until_and_size() {
    let e = Env::default();
    let s = setup(&e);
    let now = e.ledger().timestamp();
    let one = vec![&e, Address::generate(&e)];
    refused(
        s.token.try_set_approval(&s.manager, &one, &(now - 1)),
        PermissionError::ApprovalInThePast,
    );
    refused(s.token.try_set_approval(&s.manager, &one, &1), PermissionError::ApprovalInThePast);
    s.token.set_approval(&s.manager, &one, &now);
    assert!(s.token.is_allowed(&one.get(0).unwrap()));
    s.token.set_approval(&s.manager, &one, &0);
    assert!(!s.token.is_allowed(&one.get(0).unwrap()));

    let mut many = vec![&e];
    for _ in 0..MAX_APPROVALS {
        many.push_back(Address::generate(&e));
    }
    s.token.set_approval(&s.manager, &many, &NO_EXPIRY);
    many.push_back(Address::generate(&e));
    refused(
        s.token.try_set_approval(&s.manager, &many, &NO_EXPIRY),
        PermissionError::TooManyAccounts,
    );
}
