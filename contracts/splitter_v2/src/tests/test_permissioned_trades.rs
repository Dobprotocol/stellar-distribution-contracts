//! A pool whose shares only trade between allowed wallets. The splitter code is
//! the regular one: the rule lives in the participation token, and these tests
//! prove it holds through every path that moves shares.

use soroban_sdk::{testutils::Address as _, token, vec, Address, Env, String};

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

fn setup(e: &Env) -> Pool<'_> {
    e.mock_all_auths();
    let (splitter, address) = create_splitter(e);
    let admin = Address::generate(e);
    let seller = Address::generate(e);
    let buyer = Address::generate(e);

    let id = e.register(participation_token::ParticipationToken, ());
    let shares = participation_token::ParticipationTokenClient::new(e, &id);
    let name = String::from_str(e, "Pool Shares");
    shares.initialize_permissioned(&address, &0, &name, &name, &admin);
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

    p.shares.set_allowed(&vec![&e, p.buyer.clone()], &true);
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
    p.shares.set_allowed(&vec![&e, p.seller.clone()], &false);

    assert!(p.splitter.try_cancel_listing(&p.seller).is_err());
    p.shares.set_allowed(&vec![&e, p.buyer.clone()], &true);
    p.splitter.buy_shares(&p.buyer, &p.seller, &500);

    p.shares.set_allowed(&vec![&e, p.seller.clone()], &true);
    p.splitter.cancel_listing(&p.seller);
    assert_eq!(p.shares.balance(&p.seller), 5500);
    assert_eq!(p.shares.balance(&p.address), 0);
}

#[test]
fn removed_holder_keeps_its_payouts() {
    let e = Env::default();
    let p = setup(&e);
    p.pay_admin.mint(&p.address, &10_000);
    p.shares.set_allowed(&vec![&e, p.seller.clone()], &false);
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
