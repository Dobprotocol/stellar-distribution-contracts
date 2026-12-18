//! A pool whose shares only trade between allowed wallets. The splitter code is
//! the regular one: the rule lives in the participation token, and these tests
//! prove it holds through every path that moves shares.

use participation_token::{Backing, Rules, NO_EXPIRY};
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Ledger},
    token, vec, Address, Env, String,
};

use crate::{contract::SplitterV2Client, storage::ShareDataKey, tests::helpers::*};

struct Pool<'a> {
    splitter: SplitterV2Client<'a>,
    address: Address,
    shares: participation_token::ParticipationTokenClient<'a>,
    admin: Address,
    seller: Address,
    buyer: Address,
    pay: token::Client<'a>,
    pay_admin: token::StellarAssetClient<'a>,
}

impl Pool<'_> {
    fn approve(&self, account: &Address, until: u64) {
        self.shares.set_approval(&self.admin, &vec![&self.shares.env, account.clone()], &until);
    }
}

fn setup(e: &Env) -> Pool<'_> {
    setup_with(e, 0, 0)
}

const DAY: u64 = 86_400;

fn setup_with(e: &Env, lockup: u64, max_holders: u32) -> Pool<'_> {
    e.mock_all_auths();
    e.ledger().set_timestamp(1_000 * DAY);
    let (splitter, address) = create_splitter(e);
    let admin = Address::generate(e);
    let seller = Address::generate(e);
    let buyer = Address::generate(e);

    let name = String::from_str(e, "Pool Shares");
    let rules = Rules { regime: symbol_short!("us_regd"), lockup, max_holders };
    let id = e.register(
        participation_token::ParticipationToken,
        (
            address.clone(),
            0u32,
            name.clone(),
            name,
            Some(admin.clone()),
            Some(rules),
            None::<Backing>,
        ),
    );
    let shares = participation_token::ParticipationTokenClient::new(e, &id);
    splitter.init(
        &admin,
        &vec![
            e,
            ShareDataKey { shareholder: admin.clone(), share: 4000 },
            ShareDataKey { shareholder: seller.clone(), share: 6000 },
        ],
        &true,
        &id,
    );

    let (pay, pay_admin, _) = create_reward_token(e, &Address::generate(e));
    setup_test_commission_recipient(e, &splitter, &[&pay_admin]);
    pay_admin.mint(&seller, &0);
    pay_admin.mint(&buyer, &1_000_000);
    Pool { splitter, address, shares, admin, seller, buyer, pay, pay_admin }
}

#[test]
fn buy_is_refused_until_the_buyer_is_allowed() {
    let e = Env::default();
    let p = setup(&e);
    p.splitter.list_shares_for_sale(&p.seller, &1000, &10, &p.pay.address);

    assert!(p.splitter.try_buy_shares(&p.buyer, &p.seller, &600).is_err());
    // Nothing moved: no payment, no shares, listing intact.
    assert_eq!(p.pay.balance(&p.buyer), 1_000_000);
    assert_eq!(p.pay.balance(&p.seller), 0);
    assert_eq!(p.splitter.get_listing(&p.seller).unwrap().shares_for_sale, 1000);

    p.approve(&p.buyer, NO_EXPIRY);
    p.splitter.buy_shares(&p.buyer, &p.seller, &600);
    assert_eq!(p.shares.balance(&p.buyer), 600);
    assert_eq!(p.pay.balance(&p.seller), 5910);
}

#[test]
fn going_around_the_marketplace_is_refused_too() {
    let e = Env::default();
    let p = setup(&e);
    assert!(p.splitter.try_transfer_shares(&p.seller, &p.buyer, &100).is_err());
    assert!(p.shares.try_transfer(&p.seller, &p.buyer, &100).is_err());
    assert_eq!(p.shares.balance(&p.buyer), 0);
}

#[test]
fn cancel_returns_the_escrow() {
    let e = Env::default();
    let p = setup(&e);
    p.splitter.list_shares_for_sale(&p.seller, &1000, &10, &p.pay.address);
    p.splitter.cancel_listing(&p.seller);
    assert_eq!(p.shares.balance(&p.seller), 6000);
}

/// A seller removed while listed keeps the sale open (an allowed buyer can still
/// pay them) but cannot cancel until listed again, because cancelling is a
/// transfer to them.
#[test]
fn seller_removed_while_listed_can_still_be_bought_out() {
    let e = Env::default();
    let p = setup(&e);
    p.splitter.list_shares_for_sale(&p.seller, &1000, &10, &p.pay.address);
    p.approve(&p.seller, 0);

    assert!(p.splitter.try_cancel_listing(&p.seller).is_err());
    p.approve(&p.buyer, NO_EXPIRY);
    p.splitter.buy_shares(&p.buyer, &p.seller, &500);

    p.approve(&p.seller, NO_EXPIRY);
    p.splitter.cancel_listing(&p.seller);
    assert_eq!(p.shares.balance(&p.seller), 5500);
    assert_eq!(p.shares.balance(&p.address), 0);
}

#[test]
fn removed_holder_keeps_its_payouts() {
    let e = Env::default();
    let p = setup(&e);
    p.pay_admin.mint(&p.address, &10_000);
    p.approve(&p.seller, 0);
    let round = p.splitter.create_distribution(&p.pay.address);
    p.splitter.claim(&p.seller, &round);
    assert!(p.pay.balance(&p.seller) > 5_900);
}

#[test]
fn update_shares_lists_the_new_holder() {
    let e = Env::default();
    let p = setup(&e);
    p.splitter.update_shares(&vec![
        &e,
        ShareDataKey { shareholder: p.admin.clone(), share: 3000 },
        ShareDataKey { shareholder: p.seller.clone(), share: 6000 },
        ShareDataKey { shareholder: p.buyer.clone(), share: 1000 },
    ]);
    assert!(p.shares.is_allowed(&p.buyer));
    assert_eq!(p.shares.balance(&p.buyer), 1000);
}

#[test]
fn lockup_applies_to_the_cap_table_and_to_every_purchase() {
    let e = Env::default();
    let p = setup_with(&e, 10 * DAY, 0);
    p.approve(&p.buyer, NO_EXPIRY);
    // The issuer sells from day one; its investors wait.
    assert!(p.splitter.try_list_shares_for_sale(&p.seller, &1000, &10, &p.pay.address).is_err());
    p.splitter.list_shares_for_sale(&p.admin, &1000, &10, &p.pay.address);
    p.pay_admin.mint(&p.admin, &0);
    p.splitter.buy_shares(&p.buyer, &p.admin, &400);
    assert_eq!(p.shares.locked_of(&p.buyer), 400);
    assert!(p.splitter.try_list_shares_for_sale(&p.buyer, &1, &10, &p.pay.address).is_err());

    e.ledger().set_timestamp(1_010 * DAY);
    p.splitter.list_shares_for_sale(&p.seller, &1000, &10, &p.pay.address);
    p.splitter.cancel_listing(&p.seller);
    assert_eq!(p.shares.locked_of(&p.seller), 0);
    p.splitter.list_shares_for_sale(&p.buyer, &400, &10, &p.pay.address);
}

#[test]
fn a_full_pool_refuses_a_new_buyer() {
    let e = Env::default();
    // The creator holds shares too, and counts (AUDIT 2026-12 M-2): admin + seller.
    let p = setup_with(&e, 0, 2);
    p.approve(&p.buyer, NO_EXPIRY);
    p.splitter.list_shares_for_sale(&p.seller, &1000, &10, &p.pay.address);
    assert!(p.splitter.try_buy_shares(&p.buyer, &p.seller, &10).is_err());
    assert_eq!(p.pay.balance(&p.buyer), 1_000_000);
    p.splitter.cancel_listing(&p.seller);
    // Selling the whole position frees the place.
    p.splitter.list_shares_for_sale(&p.seller, &6000, &10, &p.pay.address);
    p.splitter.buy_shares(&p.buyer, &p.seller, &6000);
    assert_eq!(p.shares.holder_count(), 2);
}

/// The pool is created on top of a token that already exists, pays, and the
/// shares can be turned back into it.
#[test]
fn a_pool_that_wraps_an_existing_token() {
    let e = Env::default();
    e.mock_all_auths();
    let (splitter, address) = create_splitter(&e);
    let (admin, holder) = (Address::generate(&e), Address::generate(&e));
    let (asset, asset_admin, _) = create_reward_token(&e, &Address::generate(&e));
    asset_admin.mint(&admin, &20_000);

    let name = String::from_str(&e, "Wrapped");
    let rules = Rules { regime: symbol_short!("us_regs"), lockup: 0, max_holders: 0 };
    let backing = Some(Backing { underlying: asset.address.clone(), lot_size: 2 });
    let id = e.register(
        participation_token::ParticipationToken,
        (address.clone(), 0u32, name.clone(), name, Some(admin.clone()), Some(rules), backing),
    );
    let shares = participation_token::ParticipationTokenClient::new(&e, &id);

    let cap_table = vec![
        &e,
        ShareDataKey { shareholder: admin.clone(), share: 7500 },
        ShareDataKey { shareholder: holder.clone(), share: 2500 },
    ];
    assert!(splitter.try_init(&admin, &cap_table, &true, &id).is_err());
    asset.transfer(&admin, &id, &20_000);
    splitter.init(&admin, &cap_table, &true, &id);

    let (pay, pay_admin, _) = create_reward_token(&e, &Address::generate(&e));
    setup_test_commission_recipient(&e, &splitter, &[&pay_admin]);
    pay_admin.mint(&address, &10_000);
    let round = splitter.create_distribution(&pay.address);
    splitter.claim(&holder, &round);
    assert!(pay.balance(&holder) > 2_400);

    shares.set_redemptions_open(&true);
    shares.unwrap(&holder, &2500);
    assert_eq!(asset.balance(&holder), 5_000);
}
