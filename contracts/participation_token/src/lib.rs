#![no_std]
//! Participation token for DistributionPoolV2 (Soroban-native, mintable).
//!
//! V2 splitter `init` mints participation shares to shareholders via
//! `StellarAssetClient.mint(to, amount)`, and the marketplace/distribution
//! paths use the SEP-41 `TokenClient` (`balance`, `transfer`, …). A classic
//! Stellar-asset SAC can't serve this (mint-to-issuer is invalid and every
//! shareholder would need a trustline first). This contract is a pure Soroban
//! token — admin (the splitter) mints freely, no trustlines — implementing the
//! SEP-41 interface plus the `mint` / `set_admin` admin functions the splitter
//! calls. Deploy one instance per pool, initialized with `admin = splitter`.
//!
//! ## Permissioned trades (optional, chosen once at creation)
//!
//! `initialize_permissioned` adds a `manager` (the pool creator) and an
//! allowlist: shares can only be RECEIVED by an allowed address. The check sits
//! in the token, not in the marketplace, so it covers `buy_shares`,
//! `transfer_shares` and a plain wallet-to-wallet `transfer` alike, and the
//! splitter needs no change. A token created with `initialize` has no manager
//! and behaves exactly as before; neither kind can be turned into the other, so
//! a holder always knows which rules they bought under.
//!
//! Only the recipient is checked. A wallet removed from the list cannot get
//! more shares but can still sell to an allowed one, and keeps its payouts:
//! removing somebody must not be a way to trap or confiscate their position.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, Address,
    Env, String, Vec,
};

mod test_audit_2026_08;
mod test_permissioned;

/// Numbered away from the splitter's own errors (1..), because a refusal inside
/// `buy_shares` surfaces through the splitter and the two must not be confused.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum PermissionError {
    /// The recipient is not on this pool's allowlist.
    RecipientNotAllowed = 101,
    /// The token was created without permissioned trades.
    NotPermissioned = 102,
}

const DAY_IN_LEDGERS: u32 = 17280;
const INSTANCE_BUMP_AMOUNT: u32 = 30 * DAY_IN_LEDGERS;
const INSTANCE_LIFETIME_THRESHOLD: u32 = INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS;
const BALANCE_BUMP_AMOUNT: u32 = 120 * DAY_IN_LEDGERS;
const BALANCE_LIFETIME_THRESHOLD: u32 = BALANCE_BUMP_AMOUNT - DAY_IN_LEDGERS;

#[derive(Clone)]
#[contracttype]
pub struct AllowanceDataKey {
    pub from: Address,
    pub spender: Address,
}

#[derive(Clone)]
#[contracttype]
pub struct AllowanceValue {
    pub amount: i128,
    pub expiration_ledger: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct TokenMetadata {
    pub decimal: u32,
    pub name: String,
    pub symbol: String,
}

#[derive(Clone)]
#[contracttype]
pub enum DataKey {
    Admin,
    Metadata,
    Balance(Address),
    Allowance(AllowanceDataKey),
    TotalSupply,
    /// Who edits the allowlist. Its presence is what makes a token permissioned.
    Manager,
    /// true = allowed, false = removed on purpose, absent = never listed.
    Allowed(Address),
}

fn read_admin(e: &Env) -> Address {
    e.storage().instance().get(&DataKey::Admin).unwrap()
}

/// AUDIT 2026-08 (P-1). Every amount that crosses the token boundary must be
/// non-negative. Without this, `spend_balance`'s `balance < amount` guard is
/// vacuous for negative amounts and `balance - amount` *adds*, so
/// `transfer(attacker, victim, -100)` credits the attacker and debits the
/// victim with no allowance at all. Same trick makes `burn` mint.
fn check_nonnegative_amount(amount: i128) {
    if amount < 0 {
        panic!("negative amount is not allowed");
    }
}

fn read_total_supply(e: &Env) -> i128 {
    e.storage().instance().get(&DataKey::TotalSupply).unwrap_or(0)
}

fn write_total_supply(e: &Env, amount: i128) {
    e.storage().instance().set(&DataKey::TotalSupply, &amount);
}

fn bump_instance(e: &Env) {
    e.storage()
        .instance()
        .extend_ttl(INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
}

fn read_balance(e: &Env, addr: &Address) -> i128 {
    let key = DataKey::Balance(addr.clone());
    if let Some(b) = e.storage().persistent().get::<DataKey, i128>(&key) {
        e.storage()
            .persistent()
            .extend_ttl(&key, BALANCE_LIFETIME_THRESHOLD, BALANCE_BUMP_AMOUNT);
        b
    } else {
        0
    }
}

fn write_balance(e: &Env, addr: &Address, amount: i128) {
    let key = DataKey::Balance(addr.clone());
    e.storage().persistent().set(&key, &amount);
    e.storage()
        .persistent()
        .extend_ttl(&key, BALANCE_LIFETIME_THRESHOLD, BALANCE_BUMP_AMOUNT);
}

fn read_allowance(e: &Env, from: &Address, spender: &Address) -> AllowanceValue {
    let key = DataKey::Allowance(AllowanceDataKey { from: from.clone(), spender: spender.clone() });
    if let Some(a) = e.storage().temporary().get::<DataKey, AllowanceValue>(&key) {
        if a.expiration_ledger < e.ledger().sequence() {
            AllowanceValue { amount: 0, expiration_ledger: a.expiration_ledger }
        } else {
            a
        }
    } else {
        AllowanceValue { amount: 0, expiration_ledger: 0 }
    }
}

fn write_allowance(e: &Env, from: &Address, spender: &Address, amount: i128, expiration_ledger: u32) {
    let key = DataKey::Allowance(AllowanceDataKey { from: from.clone(), spender: spender.clone() });
    if amount > 0 && expiration_ledger < e.ledger().sequence() {
        panic!("expiration_ledger is in the past");
    }
    e.storage().temporary().set(&key, &AllowanceValue { amount, expiration_ledger });
    if amount > 0 {
        let live = expiration_ledger.checked_sub(e.ledger().sequence()).unwrap();
        e.storage().temporary().extend_ttl(&key, live, live);
    }
}

fn spend_allowance(e: &Env, from: &Address, spender: &Address, amount: i128) {
    let allowance = read_allowance(e, from, spender);
    if allowance.amount < amount {
        panic!("insufficient allowance");
    }
    if amount > 0 {
        write_allowance(e, from, spender, allowance.amount - amount, allowance.expiration_ledger);
    }
}

fn receive_balance(e: &Env, addr: &Address, amount: i128) {
    write_balance(e, addr, read_balance(e, addr) + amount);
}

fn spend_balance(e: &Env, addr: &Address, amount: i128) {
    let balance = read_balance(e, addr);
    if balance < amount {
        panic!("insufficient balance");
    }
    write_balance(e, addr, balance - amount);
}

fn read_manager(e: &Env) -> Option<Address> {
    e.storage().instance().get(&DataKey::Manager)
}

fn require_manager(e: &Env) -> Address {
    match read_manager(e) {
        Some(manager) => {
            manager.require_auth();
            manager
        }
        None => panic_with_error!(e, PermissionError::NotPermissioned),
    }
}

fn read_allowed(e: &Env, addr: &Address) -> Option<bool> {
    let key = DataKey::Allowed(addr.clone());
    let allowed = e.storage().persistent().get::<DataKey, bool>(&key);
    if allowed.is_some() {
        e.storage()
            .persistent()
            .extend_ttl(&key, BALANCE_LIFETIME_THRESHOLD, BALANCE_BUMP_AMOUNT);
    }
    allowed
}

fn write_allowed(e: &Env, addr: &Address, allowed: bool) {
    let key = DataKey::Allowed(addr.clone());
    e.storage().persistent().set(&key, &allowed);
    e.storage()
        .persistent()
        .extend_ttl(&key, BALANCE_LIFETIME_THRESHOLD, BALANCE_BUMP_AMOUNT);
    e.events().publish((symbol_short!("allowed"), addr.clone()), allowed);
}

/// The pool (token admin) is always allowed: the marketplace escrows listed
/// shares in it.
fn can_receive(e: &Env, to: &Address) -> bool {
    read_manager(e).is_none() || *to == read_admin(e) || read_allowed(e, to) == Some(true)
}

fn check_recipient(e: &Env, to: &Address) {
    if !can_receive(e, to) {
        panic_with_error!(e, PermissionError::RecipientNotAllowed);
    }
}

#[contract]
pub struct ParticipationToken;

#[contractimpl]
impl ParticipationToken {
    /// Initialize the token. `admin` is the splitter contract so it can mint.
    pub fn initialize(e: Env, admin: Address, decimal: u32, name: String, symbol: String) {
        if e.storage().instance().has(&DataKey::Admin) {
            panic!("already initialized");
        }
        e.storage().instance().set(&DataKey::Admin, &admin);
        e.storage()
            .instance()
            .set(&DataKey::Metadata, &TokenMetadata { decimal, name, symbol });
        bump_instance(&e);
    }

    /// Same as `initialize`, for a pool whose shares only move to allowed
    /// wallets. `manager` (the pool creator) edits the list and starts on it.
    pub fn initialize_permissioned(
        e: Env,
        admin: Address,
        decimal: u32,
        name: String,
        symbol: String,
        manager: Address,
    ) {
        Self::initialize(e.clone(), admin, decimal, name, symbol);
        e.storage().instance().set(&DataKey::Manager, &manager);
        write_allowed(&e, &manager, true);
    }

    /// Allow or remove wallets. Manager only.
    pub fn set_allowed(e: Env, accounts: Vec<Address>, allowed: bool) {
        require_manager(&e);
        bump_instance(&e);
        for account in accounts.iter() {
            write_allowed(&e, &account, allowed);
        }
    }

    /// Hand the allowlist to another wallet. Both sign, so it cannot be sent to
    /// an address nobody controls.
    pub fn set_manager(e: Env, new_manager: Address) {
        let manager = require_manager(&e);
        new_manager.require_auth();
        bump_instance(&e);
        e.storage().instance().set(&DataKey::Manager, &new_manager);
        e.events().publish((symbol_short!("set_mgr"), manager), new_manager);
    }

    /// None when trades are open to anyone.
    pub fn manager(e: Env) -> Option<Address> {
        read_manager(&e)
    }

    /// Whether `account` may receive shares right now.
    pub fn is_allowed(e: Env, account: Address) -> bool {
        can_receive(&e, &account)
    }

    /// Admin-only mint (called by the splitter during init / update_shares).
    ///
    /// On a permissioned token a first-time recipient is listed by the mint
    /// itself: the pool admin named them in the cap table. A wallet that was
    /// explicitly removed is refused until the manager lists it again.
    pub fn mint(e: Env, to: Address, amount: i128) {
        check_nonnegative_amount(amount);
        let admin = read_admin(&e);
        admin.require_auth();
        bump_instance(&e);
        if read_manager(&e).is_some() && to != admin && read_allowed(&e, &to).is_none() {
            write_allowed(&e, &to, true);
        }
        check_recipient(&e, &to);
        receive_balance(&e, &to, amount);
        write_total_supply(&e, read_total_supply(&e) + amount);
        e.events().publish((symbol_short!("mint"), admin, to), amount);
    }

    /// Admin-only clawback (AUDIT 2026-08 / P-2). The V2 splitter's
    /// `update_shares` needs to take shares back when a holder's share is
    /// lowered; without this the whole re-allocation path panicked on a
    /// non-existent function. Mirrors the Stellar Asset Contract semantics:
    /// the token admin — which for a participation token IS the pool splitter
    /// — may burn a holder's balance.
    pub fn clawback(e: Env, from: Address, amount: i128) {
        check_nonnegative_amount(amount);
        let admin = read_admin(&e);
        admin.require_auth();
        bump_instance(&e);
        spend_balance(&e, &from, amount);
        write_total_supply(&e, read_total_supply(&e) - amount);
        e.events().publish((symbol_short!("clawback"), admin, from), amount);
    }

    /// Live circulating supply. The V2 splitter uses it to assert that the
    /// participation supply still matches the pool's configured total, which
    /// is the fixed denominator of every distribution.
    pub fn total_supply(e: Env) -> i128 {
        read_total_supply(&e)
    }

    /// Transfer admin (e.g. handing token control to the splitter).
    pub fn set_admin(e: Env, new_admin: Address) {
        let admin = read_admin(&e);
        admin.require_auth();
        bump_instance(&e);
        e.storage().instance().set(&DataKey::Admin, &new_admin);
        e.events().publish((symbol_short!("set_admin"), admin), new_admin);
    }

    pub fn admin(e: Env) -> Address {
        read_admin(&e)
    }

    // ── SEP-41 ──────────────────────────────────────────────────────────────

    pub fn allowance(e: Env, from: Address, spender: Address) -> i128 {
        read_allowance(&e, &from, &spender).amount
    }

    pub fn approve(e: Env, from: Address, spender: Address, amount: i128, expiration_ledger: u32) {
        check_nonnegative_amount(amount);
        from.require_auth();
        bump_instance(&e);
        write_allowance(&e, &from, &spender, amount, expiration_ledger);
        e.events().publish((symbol_short!("approve"), from, spender), (amount, expiration_ledger));
    }

    pub fn balance(e: Env, id: Address) -> i128 {
        bump_instance(&e);
        read_balance(&e, &id)
    }

    pub fn transfer(e: Env, from: Address, to: Address, amount: i128) {
        check_nonnegative_amount(amount);
        from.require_auth();
        bump_instance(&e);
        check_recipient(&e, &to);
        spend_balance(&e, &from, amount);
        receive_balance(&e, &to, amount);
        e.events().publish((symbol_short!("transfer"), from, to), amount);
    }

    pub fn transfer_from(e: Env, spender: Address, from: Address, to: Address, amount: i128) {
        check_nonnegative_amount(amount);
        spender.require_auth();
        bump_instance(&e);
        check_recipient(&e, &to);
        spend_allowance(&e, &from, &spender, amount);
        spend_balance(&e, &from, amount);
        receive_balance(&e, &to, amount);
        e.events().publish((symbol_short!("transfer"), from, to), amount);
    }

    pub fn burn(e: Env, from: Address, amount: i128) {
        check_nonnegative_amount(amount);
        from.require_auth();
        bump_instance(&e);
        spend_balance(&e, &from, amount);
        write_total_supply(&e, read_total_supply(&e) - amount);
        e.events().publish((symbol_short!("burn"), from), amount);
    }

    pub fn burn_from(e: Env, spender: Address, from: Address, amount: i128) {
        check_nonnegative_amount(amount);
        spender.require_auth();
        bump_instance(&e);
        spend_allowance(&e, &from, &spender, amount);
        spend_balance(&e, &from, amount);
        write_total_supply(&e, read_total_supply(&e) - amount);
        e.events().publish((symbol_short!("burn"), from), amount);
    }

    pub fn decimals(e: Env) -> u32 {
        let m: TokenMetadata = e.storage().instance().get(&DataKey::Metadata).unwrap();
        m.decimal
    }

    pub fn name(e: Env) -> String {
        let m: TokenMetadata = e.storage().instance().get(&DataKey::Metadata).unwrap();
        m.name
    }

    pub fn symbol(e: Env) -> String {
        let m: TokenMetadata = e.storage().instance().get(&DataKey::Metadata).unwrap();
        m.symbol
    }
}
