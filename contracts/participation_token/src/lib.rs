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
//! calls. Deploy one instance per pool with `admin = splitter`.
//!
//! ## Creation is the deploy (AUDIT 2026-12 B-7)
//!
//! Everything is set by `__constructor`, inside the same transaction that
//! deploys the instance, so there is no window in which a third party can
//! initialize it first. There is no `initialize` any more.
//!
//! ## Permissioned trades (optional, chosen once at creation)
//!
//! Passing a `manager` and `rules` adds a manager (the pool creator) and the rules of
//! the regime the issuer declared: who may RECEIVE shares, how long an investor
//! waits to resell and how many may hold. The rules sit in the token, not in the
//! marketplace, so they cover `buy_shares`, `transfer_shares` and a plain
//! wallet-to-wallet `transfer` alike, and the splitter needs no change. A token
//! created without them has no manager and behaves exactly as before;
//! neither kind can be turned into the other, so a holder always knows which
//! rules they bought under. See `permissions`.
//!
//! Only the recipient is checked. A wallet removed from the list cannot get
//! more shares but can still sell to an allowed one, and keeps its payouts:
//! removing somebody must not be a way to trap or confiscate their position.
//!
//! ## Wrapping a token that already exists
//!
//! With a `Backing`, each share stands for `lot_size` units of another token held
//! here. The issuer deposits them (a plain transfer to this contract) before the
//! pool is initialized; without them the mint is refused. `sweep` returns a
//! deposit that ended up unused.
//!
//! The pool divides every payout by the total it was created with, so shares can
//! be redeemed and wrapped again but never go above that total. The income of
//! redeemed shares stays in the pool, where its admin can reclaim it.

use soroban_sdk::{
    contract, contractimpl, contracttype, panic_with_error, symbol_short, token, Address, Env,
    String, Vec,
};

mod permissions;
use permissions::*;
pub use permissions::{Approval, PermissionError, Rules, MAX_APPROVALS, MAX_LOCKUP, NO_EXPIRY};

mod test_audit_2026_08;
mod test_permissioned;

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
    /// Who manages the list. Its presence is what makes a token permissioned.
    Manager,
    Rules,
    HolderCount,
    /// Absent = never listed.
    Approval(Address),
    Distributor(Address),
    Lots(Address),
    Escrowed(Address),
    Backing,
    RedemptionsOpen,
    /// What the pool minted: the fixed total it divides payouts by.
    PoolSupply,
    /// Was the manager once: its approvals stay valid (see `can_receive`).
    FormerManager(Address),
}

/// What one share stands for when the pool wraps a token that already exists.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct Backing {
    pub underlying: Address,
    pub lot_size: i128,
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
    e.storage().instance().extend_ttl(INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
}

pub(crate) fn bump_persistent(e: &Env, key: &DataKey) {
    e.storage().persistent().extend_ttl(key, BALANCE_LIFETIME_THRESHOLD, BALANCE_BUMP_AMOUNT);
}

fn read_balance(e: &Env, addr: &Address) -> i128 {
    let key = DataKey::Balance(addr.clone());
    if let Some(b) = e.storage().persistent().get::<DataKey, i128>(&key) {
        e.storage().persistent().extend_ttl(&key, BALANCE_LIFETIME_THRESHOLD, BALANCE_BUMP_AMOUNT);
        b
    } else {
        0
    }
}

fn write_balance(e: &Env, addr: &Address, amount: i128) {
    let key = DataKey::Balance(addr.clone());
    e.storage().persistent().set(&key, &amount);
    e.storage().persistent().extend_ttl(&key, BALANCE_LIFETIME_THRESHOLD, BALANCE_BUMP_AMOUNT);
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

fn write_allowance(
    e: &Env,
    from: &Address,
    spender: &Address,
    amount: i128,
    expiration_ledger: u32,
) {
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

fn read_backing(e: &Env) -> Option<Backing> {
    e.storage().instance().get(&DataKey::Backing)
}

fn require_backing(e: &Env) -> Backing {
    read_backing(e).unwrap_or_else(|| panic_with_error!(e, PermissionError::NotWrapper))
}

fn move_shares(e: &Env, from: &Address, to: &Address, amount: i128) {
    before_move(e, Some(from), Some(to), amount);
    spend_balance(e, from, amount);
    receive_balance(e, to, amount);
}

/// No wrapped share exists without its underlying already here. Checked against
/// the real balance, so a token that charges a fee on transfer is refused.
fn create_shares(e: &Env, to: &Address, amount: i128) {
    let supply = read_total_supply(e) + amount;
    if let Some(Backing { underlying, lot_size }) = read_backing(e) {
        let held = token::Client::new(e, &underlying).balance(&e.current_contract_address());
        if held < supply * lot_size {
            panic_with_error!(e, PermissionError::NotBacked);
        }
    }
    before_move(e, None, Some(to), amount);
    receive_balance(e, to, amount);
    write_total_supply(e, supply);
}

fn destroy_shares(e: &Env, from: &Address, amount: i128) {
    before_move(e, Some(from), None, amount);
    spend_balance(e, from, amount);
    write_total_supply(e, read_total_supply(e) - amount);
}

fn check_not_wrapper(e: &Env) {
    if read_backing(e).is_some() {
        panic_with_error!(e, PermissionError::UseUnwrap);
    }
}

fn read_pool_supply(e: &Env) -> i128 {
    e.storage().instance().get(&DataKey::PoolSupply).unwrap_or(0)
}

#[contract]
pub struct ParticipationToken;

#[contractimpl]
impl ParticipationToken {
    /// Runs once, inside the deploy. `admin` is the splitter so it can mint.
    ///
    /// For a pool with permissioned trades pass `manager` (the pool creator, who
    /// manages the list and starts on it) and `rules`; with `backing` the shares
    /// wrap a token that already exists. An open token passes the three as None.
    pub fn __constructor(
        e: Env,
        admin: Address,
        decimal: u32,
        name: String,
        symbol: String,
        manager: Option<Address>,
        rules: Option<Rules>,
        backing: Option<Backing>,
    ) {
        let store = e.storage().instance();
        store.set(&DataKey::Admin, &admin);
        store.set(&DataKey::Metadata, &TokenMetadata { decimal, name, symbol });
        match (manager, rules) {
            (None, None) if backing.is_none() => {}
            (Some(manager), Some(rules)) => {
                if rules.lockup > MAX_LOCKUP || backing.as_ref().is_some_and(|b| b.lot_size <= 0) {
                    panic_with_error!(&e, PermissionError::InvalidRules);
                }
                store.set(&DataKey::Manager, &manager);
                store.set(&DataKey::Rules, &rules);
                if let Some(backing) = backing {
                    store.set(&DataKey::Backing, &backing);
                }
                write_distributor(&e, &manager, true, &manager);
            }
            // Rules without a manager, or a backing without rules.
            _ => panic_with_error!(&e, PermissionError::InvalidRules),
        }
        bump_instance(&e);
    }

    /// Approve wallets until a moment (NO_EXPIRY = forever) or remove them (0).
    /// `operator` is the manager or a distributor; a distributor must not undo
    /// what the issuer or another one decided. At most MAX_APPROVALS wallets.
    pub fn set_approval(e: Env, operator: Address, accounts: Vec<Address>, until: u64) {
        let Some(manager) = read_manager(&e) else {
            panic_with_error!(&e, PermissionError::NotPermissioned)
        };
        operator.require_auth();
        bump_instance(&e);
        if !is_distributor(&e, &operator) {
            panic_with_error!(&e, PermissionError::NotDistributor);
        }
        // AUDIT 2026-12 B-6.
        if accounts.len() > MAX_APPROVALS {
            panic_with_error!(&e, PermissionError::TooManyAccounts);
        }
        if until != 0 && until < e.ledger().timestamp() {
            panic_with_error!(&e, PermissionError::ApprovalInThePast);
        }
        for account in accounts.iter() {
            if operator != manager && read_approval(&e, &account).is_some_and(|a| a.by != operator)
            {
                panic_with_error!(&e, PermissionError::NotYourApproval);
            }
            write_approval(&e, &account, until, &operator);
        }
    }

    /// Name who sells for the issuer. Manager only. Removing one voids the
    /// approvals it gave (they are not deleted: `approval` still shows them).
    pub fn set_distributor(e: Env, account: Address, enabled: bool) {
        let manager = require_manager(&e);
        bump_instance(&e);
        if account == manager {
            panic_with_error!(&e, PermissionError::ManagerIsDistributor);
        }
        write_distributor(&e, &account, enabled, &manager);
    }

    /// Hand the token to another wallet. Both sign, so it cannot be sent to an
    /// address nobody controls.
    pub fn set_manager(e: Env, new_manager: Address) {
        let manager = require_manager(&e);
        if new_manager == manager {
            return;
        }
        new_manager.require_auth();
        bump_instance(&e);
        e.storage().instance().set(&DataKey::Manager, &new_manager);
        write_former_manager(&e, &manager);
        write_distributor(&e, &manager, false, &new_manager);
        write_distributor(&e, &new_manager, true, &new_manager);
        e.events().publish((symbol_short!("set_mgr"), manager), new_manager);
    }

    /// None when trades are open to anyone.
    pub fn manager(e: Env) -> Option<Address> {
        read_manager(&e)
    }

    pub fn rules(e: Env) -> Option<Rules> {
        read_rules(&e)
    }

    /// Wallets holding right now, distributors and the manager included; only
    /// the pool (escrow) does not count.
    pub fn holder_count(e: Env) -> u32 {
        read_holder_count(&e)
    }

    /// Whether `account` may receive shares right now: approved, not expired and
    /// approved by the manager, a former manager or a distributor still enabled.
    pub fn is_allowed(e: Env, account: Address) -> bool {
        can_receive(&e, &account)
    }

    pub fn approval(e: Env, account: Address) -> Option<Approval> {
        read_approval(&e, &account)
    }

    pub fn is_distributor(e: Env, account: Address) -> bool {
        is_distributor(&e, &account)
    }

    /// Shares of `account` it cannot sell or redeem yet.
    pub fn locked_of(e: Env, account: Address) -> i128 {
        locked_of(&e, &account)
    }

    // ── Wrapped token ───────────────────────────────────────────────────────

    /// None when the shares do not wrap another token.
    pub fn backing(e: Env) -> Option<Backing> {
        read_backing(&e)
    }

    pub fn redemptions_open(e: Env) -> bool {
        e.storage().instance().get(&DataKey::RedemptionsOpen).unwrap_or(false)
    }

    /// Leaving the wrapper leaves its rules, so only the manager can unwrap until
    /// it opens redemptions. Locked shares never can.
    pub fn set_redemptions_open(e: Env, open: bool) {
        require_manager(&e);
        require_backing(&e);
        bump_instance(&e);
        e.storage().instance().set(&DataKey::RedemptionsOpen, &open);
        e.events().publish((symbol_short!("redeem"),), open);
    }

    /// Return shares and get the original token back.
    pub fn unwrap(e: Env, from: Address, shares: i128) {
        check_nonnegative_amount(shares);
        from.require_auth();
        bump_instance(&e);
        let backing = require_backing(&e);
        if !Self::redemptions_open(e.clone()) && read_manager(&e) != Some(from.clone()) {
            panic_with_error!(&e, PermissionError::RedemptionsClosed);
        }
        destroy_shares(&e, &from, shares);
        token::Client::new(&e, &backing.underlying).transfer(
            &e.current_contract_address(),
            &from,
            &(shares * backing.lot_size),
        );
        e.events().publish((symbol_short!("unwrapped"), from), shares);
    }

    /// Put redeemed shares back in circulation. Manager only.
    pub fn wrap(e: Env, to: Address, shares: i128) {
        check_nonnegative_amount(shares);
        let manager = require_manager(&e);
        bump_instance(&e);
        let backing = require_backing(&e);
        if read_total_supply(&e) + shares > read_pool_supply(&e) {
            panic_with_error!(&e, PermissionError::AbovePoolTotal);
        }
        token::Client::new(&e, &backing.underlying).transfer(
            &manager,
            &e.current_contract_address(),
            &(shares * backing.lot_size),
        );
        create_shares(&e, &to, shares);
        e.events().publish((symbol_short!("wrapped"), to), shares);
    }

    /// Whatever is here beyond the backing (income of the original token, a
    /// deposit that was not used) goes to the manager.
    pub fn sweep(e: Env, token: Address) -> i128 {
        let manager = require_manager(&e);
        bump_instance(&e);
        let backing = require_backing(&e);
        let client = token::Client::new(&e, &token);
        let reserved =
            if token == backing.underlying { read_total_supply(&e) * backing.lot_size } else { 0 };
        let surplus = client.balance(&e.current_contract_address()) - reserved;
        if surplus <= 0 {
            panic_with_error!(&e, PermissionError::NothingToSweep);
        }
        client.transfer(&e.current_contract_address(), &manager, &surplus);
        surplus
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
        if let Some(manager) = read_manager(&e) {
            if to != admin && read_approval(&e, &to).is_none() {
                write_approval(&e, &to, NO_EXPIRY, &manager);
            }
            e.storage().instance().set(&DataKey::PoolSupply, &(read_pool_supply(&e) + amount));
        }
        create_shares(&e, &to, amount);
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
        before_clawback(&e, &from, amount);
        spend_balance(&e, &from, amount);
        write_total_supply(&e, read_total_supply(&e) - amount);
        if read_manager(&e).is_some() {
            e.storage().instance().set(&DataKey::PoolSupply, &(read_pool_supply(&e) - amount));
        }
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
        move_shares(&e, &from, &to, amount);
        e.events().publish((symbol_short!("transfer"), from, to), amount);
    }

    pub fn transfer_from(e: Env, spender: Address, from: Address, to: Address, amount: i128) {
        check_nonnegative_amount(amount);
        spender.require_auth();
        bump_instance(&e);
        spend_allowance(&e, &from, &spender, amount);
        move_shares(&e, &from, &to, amount);
        e.events().publish((symbol_short!("transfer"), from, to), amount);
    }

    pub fn burn(e: Env, from: Address, amount: i128) {
        check_nonnegative_amount(amount);
        from.require_auth();
        bump_instance(&e);
        check_not_wrapper(&e);
        destroy_shares(&e, &from, amount);
        e.events().publish((symbol_short!("burn"), from), amount);
    }

    pub fn burn_from(e: Env, spender: Address, from: Address, amount: i128) {
        check_nonnegative_amount(amount);
        spender.require_auth();
        bump_instance(&e);
        spend_allowance(&e, &from, &spender, amount);
        check_not_wrapper(&e);
        destroy_shares(&e, &from, amount);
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
