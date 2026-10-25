//! Communities (v2.3) — a pool that holds shares in another pool and passes
//! what it collects on to its own members.

extern crate std;
use soroban_sdk::{testutils::Address as _, vec, Address, Env};
use token::StellarAssetClient as TokenAdminClient;
use soroban_sdk::token;

use crate::{
    contract::SplitterV2Client,
    errors::Error,
    logic::merkle,
    tests::helpers::{
        create_participation_token, create_reward_token, create_share_data, create_splitter,
        setup_test_commission_recipient,
    },
};

struct Cascade<'a> {
    upstream: SplitterV2Client<'a>,
    upstream_addr: Address,
    community: SplitterV2Client<'a>,
    community_addr: Address,
    reward: Address,
    reward_admin: TokenAdminClient<'a>,
    other: Address,
    m1: Address,
    m2: Address,
}

/// Upstream: community 50%, `other` 50%. Community: m1 60%, m2 40%.
fn setup(env: &Env) -> Cascade<'_> {
    let admin = Address::generate(env);
    let (community, community_addr) = create_splitter(env);
    let (_, _, community_pt) = create_participation_token(env, &community_addr);
    let m1 = Address::generate(env);
    let m2 = Address::generate(env);
    community.init(&admin, &create_share_data(env, &[(m1.clone(), 6000), (m2.clone(), 4000)]), &true, &community_pt);

    let (upstream, upstream_addr) = create_splitter(env);
    let (_, _, upstream_pt) = create_participation_token(env, &upstream_addr);
    let other = Address::generate(env);
    upstream.init(
        &Address::generate(env),
        &create_share_data(env, &[(community_addr.clone(), 5000), (other.clone(), 5000)]),
        &true,
        &upstream_pt,
    );

    let (_, reward_admin, reward) = create_reward_token(env, &Address::generate(env));
    setup_test_commission_recipient(env, &upstream, &[&reward_admin]);
    setup_test_commission_recipient(env, &community, &[&reward_admin]);
    for a in [&other, &m1, &m2] {
        reward_admin.mint(a, &0);
    }

    Cascade { upstream, upstream_addr, community, community_addr, reward, reward_admin, other, m1, m2 }
}

#[test]
fn test_cascade_upstream_to_members() {
    let env = Env::default();
    env.mock_all_auths();
    let c = setup(&env);
    let reward = token::Client::new(&env, &c.reward);

    c.community.set_upstream(&c.upstream_addr, &true);
    assert_eq!(c.community.get_upstreams(), vec![&env, c.upstream_addr.clone()]);

    c.reward_admin.mint(&c.upstream_addr, &10_000);
    let round = c.upstream.create_distribution(&c.reward);

    // Nobody signs: the community is the direct invoker of the upstream's
    // `claim`, so its `require_auth` is satisfied by the call itself.
    env.set_auths(&[]);
    let got = c.community.claim_upstream(&c.upstream_addr, &round);
    // 10_000 − 0.5% = 9_950, half of it.
    assert_eq!(got, 4975);
    assert_eq!(reward.balance(&c.community_addr), 4975);

    // Claiming the same round again fails upstream (AlreadyClaimed).
    assert!(c.community.try_claim_upstream(&c.upstream_addr, &round).is_err());

    // What came in is distributable to the community's own members.
    env.mock_all_auths();
    let member_round = c.community.create_distribution(&c.reward);
    // 4975 − 0.5% (24) = 4951 → 60% / 40%
    assert_eq!(c.community.claim(&c.m1, &member_round), 2970);
    assert_eq!(c.community.claim(&c.m2, &member_round), 1980);
    // The other upstream holder is unaffected.
    assert_eq!(c.upstream.claim(&c.other, &round), 4975);
}

#[test]
fn test_claim_upstream_requires_listed_pool() {
    let env = Env::default();
    env.mock_all_auths();
    let c = setup(&env);
    c.reward_admin.mint(&c.upstream_addr, &10_000);
    let round = c.upstream.create_distribution(&c.reward);

    assert_eq!(c.community.try_claim_upstream(&c.upstream_addr, &round), Err(Ok(Error::NotUpstream)));

    c.community.set_upstream(&c.upstream_addr, &true);
    c.community.set_upstream(&c.upstream_addr, &true); // idempotent, no duplicate
    assert_eq!(c.community.get_upstreams().len(), 1);
    c.community.set_upstream(&c.upstream_addr, &false);
    assert_eq!(c.community.get_upstreams().len(), 0);
    assert_eq!(c.community.try_claim_upstream(&c.upstream_addr, &round), Err(Ok(Error::NotUpstream)));

    assert_eq!(c.community.try_set_upstream(&c.community_addr, &true), Err(Ok(Error::InvalidUpstream)));
}

#[test]
fn test_claim_upstream_snapshot_round() {
    let env = Env::default();
    env.mock_all_auths();
    let c = setup(&env);
    c.community.set_upstream(&c.upstream_addr, &true);
    c.upstream.set_require_snapshot(&true);

    let l0 = merkle::leaf_hash(&env, &c.community_addr, 5000);
    let l1 = merkle::leaf_hash(&env, &c.other, 5000);
    let root = merkle::hash_pair(&env, &l0, &l1);
    c.reward_admin.mint(&c.upstream_addr, &10_000);
    let round = c.upstream.create_distribution_snapshot(&c.reward, &root);

    // The live-balance path is closed on a snapshot round.
    assert!(c.community.try_claim_upstream(&c.upstream_addr, &round).is_err());

    env.set_auths(&[]);
    let got = c.community.claim_upstream_with_proof(&c.upstream_addr, &round, &5000, &vec![&env, l1.clone()]);
    assert_eq!(got, 4975);
    // A wrong balance does not verify.
    assert!(c.community.try_claim_upstream_with_proof(&c.upstream_addr, &round, &9000, &vec![&env, l1]).is_err());
}

#[test]
fn test_keeper_opens_snapshot_rounds_only() {
    let env = Env::default();
    env.mock_all_auths();
    let c = setup(&env);
    c.community.set_require_snapshot(&true);
    c.reward_admin.mint(&c.community_addr, &10_000);

    let l0 = merkle::leaf_hash(&env, &c.m1, 6000);
    let l1 = merkle::leaf_hash(&env, &c.m2, 4000);
    let root = merkle::hash_pair(&env, &l0, &l1);

    assert_eq!(c.community.try_keeper_distribution_snapshot(&c.reward, &root), Err(Ok(Error::KeeperNotSet)));

    let keeper = Address::generate(&env);
    c.community.set_keeper(&Some(keeper.clone()));
    assert_eq!(c.community.get_keeper(), Some(keeper.clone()));

    let round = c.community.keeper_distribution_snapshot(&c.reward, &root);
    // The signature asked for was the keeper's, not the admin's.
    let auths = env.auths();
    assert_eq!(auths.len(), 1);
    assert_eq!(auths[0].0, keeper);

    // The zero root (legacy round) stays forbidden through the keeper too.
    let zero = soroban_sdk::BytesN::from_array(&env, &[0u8; 32]);
    assert_eq!(c.community.try_keeper_distribution_snapshot(&c.reward, &zero), Err(Ok(Error::NotSnapshotRound)));

    assert_eq!(c.community.claim_with_proof(&c.m1, &round, &6000, &vec![&env, l1]), 5970);

    c.community.set_keeper(&None);
    assert_eq!(c.community.get_keeper(), None);
}
