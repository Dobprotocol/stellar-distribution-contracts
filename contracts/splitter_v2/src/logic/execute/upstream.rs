//! Communities (v2.3) — collecting from upstream pools.
//!
//! A community is an ordinary pool whose own contract address holds shares in
//! other pools. Those pools pay it like any holder; this module lets anyone
//! pull those payouts into the community, where they become distributable to
//! its members through the usual rounds (`distributable = balance − allocated`).
//!
//! The upstream's `claim` calls `shareholder.require_auth()`. When this
//! contract is the direct invoker, Soroban treats that auth as satisfied, so
//! nobody needs to sign for the community — the call is permissionless and the
//! funds can only ever land on the community itself.
//!
//! Only pools the admin approved (`set_upstream`) can be called, so a caller
//! cannot point the community at an arbitrary contract. The amount reported is
//! the community's balance change in the round token, not what the upstream
//! says it paid.

use soroban_sdk::{symbol_short, token, vec, Address, BytesN, Env, IntoVal, Symbol, Val, Vec};

use crate::{
    errors::Error,
    storage::{
        clear_keeper, get_keeper, get_upstreams, set_keeper, set_upstreams, ConfigDataKey,
        DistributionRound,
    },
};

/// Admin adds (`enabled = true`) or removes a pool from the upstream list.
pub fn set_upstream(env: Env, pool: Address, enabled: bool) -> Result<(), Error> {
    if !ConfigDataKey::exists(&env) {
        return Err(Error::NotInitialized);
    }
    ConfigDataKey::require_admin(&env)?;
    if pool == env.current_contract_address() {
        return Err(Error::InvalidUpstream);
    }

    let current = get_upstreams(&env);
    let mut next: Vec<Address> = Vec::new(&env);
    for p in current.iter() {
        if p != pool {
            next.push_back(p);
        }
    }
    if enabled {
        next.push_back(pool.clone());
    }
    set_upstreams(&env, &next);

    env.events().publish((symbol_short!("up_set"), pool), enabled);
    Ok(())
}

/// Collect this community's payout from a live-balance round of `pool`.
pub fn claim_upstream(env: Env, pool: Address, round_id: u64) -> Result<i128, Error> {
    let args: Vec<Val> = vec![
        &env,
        env.current_contract_address().into_val(&env),
        round_id.into_val(&env),
    ];
    collect(&env, &pool, round_id, symbol_short!("claim"), args)
}

/// Same as `claim_upstream`, for a Merkle-snapshot round of `pool`.
pub fn claim_upstream_with_proof(
    env: Env,
    pool: Address,
    round_id: u64,
    balance: i128,
    proof: Vec<BytesN<32>>,
) -> Result<i128, Error> {
    let args: Vec<Val> = vec![
        &env,
        env.current_contract_address().into_val(&env),
        round_id.into_val(&env),
        balance.into_val(&env),
        proof.into_val(&env),
    ];
    collect(&env, &pool, round_id, Symbol::new(&env, "claim_with_proof"), args)
}

fn collect(env: &Env, pool: &Address, round_id: u64, func: Symbol, args: Vec<Val>) -> Result<i128, Error> {
    if !ConfigDataKey::exists(env) {
        return Err(Error::NotInitialized);
    }
    if !get_upstreams(env).contains(pool) {
        return Err(Error::NotUpstream);
    }

    // Upstreams run this same contract, so their round decodes into our type.
    let round: DistributionRound = env.invoke_contract(
        pool,
        &Symbol::new(env, "get_round"),
        vec![env, round_id.into_val(env)],
    );
    let token_client = token::Client::new(env, &round.token);
    let me = env.current_contract_address();

    let before = token_client.balance(&me);
    let _: i128 = env.invoke_contract(pool, &func, args);
    let received = token_client.balance(&me) - before;

    if received <= 0 {
        return Err(Error::NothingToClaim);
    }

    env.events().publish(
        (symbol_short!("up_claim"), pool.clone()),
        (round_id, round.token, received),
    );
    Ok(received)
}

/// Admin sets (or, with `None`, removes) the keeper.
pub fn set_keeper_addr(env: Env, keeper: Option<Address>) -> Result<(), Error> {
    if !ConfigDataKey::exists(&env) {
        return Err(Error::NotInitialized);
    }
    ConfigDataKey::require_admin(&env)?;
    match &keeper {
        Some(k) => set_keeper(&env, k),
        None => clear_keeper(&env),
    }
    env.events().publish((symbol_short!("keeper"),), keeper);
    Ok(())
}

/// The keeper's only power: open a Merkle-snapshot round. The root decides who
/// gets paid — the same power the admin has — and is public, so anyone can
/// rebuild it from the participation token's balances and check it.
pub fn keeper_distribution_snapshot(env: Env, token_address: Address, merkle_root: BytesN<32>) -> Result<u64, Error> {
    if !ConfigDataKey::exists(&env) {
        return Err(Error::NotInitialized);
    }
    let keeper = get_keeper(&env).ok_or(Error::KeeperNotSet)?;
    keeper.require_auth();
    super::create_distribution::snapshot_checked(env, token_address, merkle_root)
}
