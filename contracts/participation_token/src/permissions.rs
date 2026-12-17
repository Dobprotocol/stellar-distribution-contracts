//! The rules of a permissioned participation token: who may receive shares,
//! until when, what cannot be resold yet and how many may hold.
//!
//! Roles:
//!  - manager: the issuer (the pool creator). Names distributors, approves and
//!    removes anyone.
//!  - distributor: sells for the issuer. Approves its own clients and can only
//!    touch the approvals it gave. The manager counts as one.
//!  - the pool (token admin): escrows the shares listed for sale.
//!  - everybody else is an investor.

use soroban_sdk::{
    contracterror, contracttype, panic_with_error, symbol_short, Address, Env, Symbol, Vec,
};

use crate::{bump_persistent, read_admin, read_balance, DataKey};

pub const DAY: u64 = 86_400;
pub const NO_EXPIRY: u64 = u64::MAX;
pub const MAX_LOCKUP: u64 = 5 * 365 * DAY;
/// Keeps a wallet's lots far below the size limit of a ledger entry.
pub const MAX_LOTS: u32 = 60;

/// Numbered away from the splitter's own errors (1..), because a refusal inside
/// `buy_shares` surfaces through the splitter and the two must not be confused.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum PermissionError {
    /// The recipient is not approved, or its approval expired.
    RecipientNotAllowed = 101,
    /// The token was created without permissioned trades.
    NotPermissioned = 102,
    /// Only the manager or a distributor may do this.
    NotDistributor = 103,
    /// That wallet was approved by somebody else.
    NotYourApproval = 104,
    /// The lockup is too long or the lot size is not positive.
    InvalidRules = 105,
    /// The shares are still inside their lockup.
    SharesLocked = 106,
    /// The limit of investors is already reached.
    TooManyHolders = 107,
    /// The shares do not wrap another token.
    NotWrapper = 108,
    /// Only the issuer can redeem until it opens redemptions.
    RedemptionsClosed = 109,
    /// There is not enough of the original token here to back the new shares.
    NotBacked = 110,
    NothingToSweep = 111,
    /// The pool divides every payout by the total it was created with.
    AbovePoolTotal = 112,
    /// The manager is always a distributor.
    ManagerIsDistributor = 113,
    /// Burning a wrapped share would lose what backs it: use `unwrap`.
    UseUnwrap = 114,
}

/// Fixed at creation, so nobody can loosen them after the sale.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct Rules {
    /// Id declared by the issuer, e.g. "us_reg_d_506c"; empty = none.
    pub regime: Symbol,
    /// Seconds an investor must wait to resell what the issuer sold it.
    pub lockup: u64,
    /// Investors holding at the same time; 0 = no limit.
    pub max_holders: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct Approval {
    /// Last second it is valid; 0 = removed.
    pub until: u64,
    pub by: Address,
}

pub fn read_manager(e: &Env) -> Option<Address> {
    e.storage().instance().get(&DataKey::Manager)
}

pub fn require_manager(e: &Env) -> Address {
    match read_manager(e) {
        Some(manager) => {
            manager.require_auth();
            manager
        }
        None => panic_with_error!(e, PermissionError::NotPermissioned),
    }
}

pub fn read_rules(e: &Env) -> Option<Rules> {
    e.storage().instance().get(&DataKey::Rules)
}

pub fn read_holder_count(e: &Env) -> u32 {
    e.storage().instance().get(&DataKey::HolderCount).unwrap_or(0)
}

fn write_holder_count(e: &Env, count: u32) {
    e.storage().instance().set(&DataKey::HolderCount, &count);
}

pub fn read_approval(e: &Env, account: &Address) -> Option<Approval> {
    let key = DataKey::Approval(account.clone());
    let approval = e.storage().persistent().get(&key);
    if approval.is_some() {
        bump_persistent(e, &key);
    }
    approval
}

pub fn write_approval(e: &Env, account: &Address, until: u64, by: &Address) {
    let key = DataKey::Approval(account.clone());
    e.storage().persistent().set(&key, &Approval { until, by: by.clone() });
    bump_persistent(e, &key);
    e.events().publish((symbol_short!("approved"), account.clone(), by.clone()), until);
}

pub fn is_distributor(e: &Env, account: &Address) -> bool {
    let key = DataKey::Distributor(account.clone());
    let yes = e.storage().persistent().has(&key);
    if yes {
        bump_persistent(e, &key);
    }
    yes
}

/// Distributors are not investors: they have no lockup and do not count.
pub fn write_distributor(e: &Env, account: &Address, enabled: bool, manager: &Address) {
    if is_distributor(e, account) != enabled {
        let key = DataKey::Distributor(account.clone());
        if enabled {
            e.storage().persistent().set(&key, &true);
            bump_persistent(e, &key);
        } else {
            e.storage().persistent().remove(&key);
        }
        if read_balance(e, account) > 0 {
            let count = read_holder_count(e);
            write_holder_count(e, if enabled { count - 1 } else { count + 1 });
        }
        e.events().publish((symbol_short!("distrib"), account.clone()), enabled);
    }
    if enabled {
        write_approval(e, account, NO_EXPIRY, manager);
    }
}

/// The pool is always allowed: the marketplace escrows listed shares in it.
pub fn can_receive(e: &Env, to: &Address) -> bool {
    read_manager(e).is_none()
        || *to == read_admin(e)
        || read_approval(e, to).is_some_and(|a| a.until >= e.ledger().timestamp())
}

/// (amount, unlock time), oldest first: the lockup is the same for every lot.
fn read_lots(e: &Env, account: &Address) -> Vec<(i128, u64)> {
    let key = DataKey::Lots(account.clone());
    match e.storage().persistent().get(&key) {
        Some(lots) => {
            bump_persistent(e, &key);
            lots
        }
        None => Vec::new(e),
    }
}

/// Shares of `account` that cannot leave it yet.
pub fn locked_of(e: &Env, account: &Address) -> i128 {
    if read_rules(e).is_none_or(|r| r.lockup == 0) || is_distributor(e, account) {
        return 0;
    }
    let now = e.ledger().timestamp();
    let locked: i128 = read_lots(e, account).iter().filter(|l| l.1 > now).map(|l| l.0).sum();
    // The pool admin can take locked shares back (`update_shares`).
    locked.min(read_balance(e, account))
}

/// Rounded up to a day, so many purchases do not make many lots.
fn add_lot(e: &Env, account: &Address, amount: i128, lockup: u64) {
    let now = e.ledger().timestamp();
    let unlock_at = (now + lockup).div_ceil(DAY) * DAY;
    let mut lots = read_lots(e, account);
    while lots.first().is_some_and(|l| l.1 <= now) {
        lots.pop_front();
    }
    let last = lots.last();
    match last {
        // With too many lots the newest one absorbs the purchase: it waits a
        // little longer, never less.
        Some((held, at)) if at == unlock_at || lots.len() >= MAX_LOTS => {
            lots.set(lots.len() - 1, (held + amount, unlock_at));
        }
        _ => lots.push_back((amount, unlock_at)),
    }
    let key = DataKey::Lots(account.clone());
    e.storage().persistent().set(&key, &lots);
    bump_persistent(e, &key);
}

fn read_escrowed(e: &Env, account: &Address) -> i128 {
    e.storage().persistent().get(&DataKey::Escrowed(account.clone())).unwrap_or(0)
}

fn write_escrowed(e: &Env, account: &Address, amount: i128) {
    let key = DataKey::Escrowed(account.clone());
    if amount == 0 {
        e.storage().persistent().remove(&key);
    } else {
        e.storage().persistent().set(&key, &amount);
        bump_persistent(e, &key);
    }
}

/// Applies the rules to a movement, BEFORE the balances change. `from` is None
/// when minting and `to` is None when burning.
///
/// Locked: what an investor receives from the issuer's side (a mint or a
/// distributor) and what it buys in the marketplace. The marketplace delivers
/// from the pool's escrow and the token cannot tell whose listing it was, so
/// every purchase there counts as bought from the issuer. A direct transfer
/// between investors is not locked again.
///
/// A seller who cancels gets its shares back unlocked: `Escrowed` remembers how
/// many it had listed. Only unlocked shares can be listed and whoever buys them
/// gets them locked, so this can never put more unlocked shares in circulation
/// than there were.
pub fn before_move(e: &Env, from: Option<&Address>, to: Option<&Address>, amount: i128) {
    let Some(rules) = read_rules(e) else { return };
    if let Some(to) = to {
        if !can_receive(e, to) {
            panic_with_error!(e, PermissionError::RecipientNotAllowed);
        }
    }
    if amount == 0 || from == to {
        return;
    }
    let pool = read_admin(e);
    let investor = |a: &Address| *a != pool && !is_distributor(e, a);
    let from_investor = from.filter(|a| investor(a));

    if let Some(from) = from_investor {
        let balance = read_balance(e, from);
        // Above the balance, `spend_balance` gives its own error.
        if amount <= balance && amount > balance - locked_of(e, from) {
            panic_with_error!(e, PermissionError::SharesLocked);
        }
        if amount == balance {
            write_holder_count(e, read_holder_count(e) - 1);
        }
        if rules.lockup > 0 && to == Some(&pool) {
            // The marketplace allows one listing per seller, so the previous is over.
            write_escrowed(e, from, amount);
        }
    }

    if let Some(to) = to.filter(|a| investor(a)) {
        if read_balance(e, to) == 0 {
            let count = read_holder_count(e) + 1;
            if rules.max_holders != 0 && count > rules.max_holders {
                panic_with_error!(e, PermissionError::TooManyHolders);
            }
            write_holder_count(e, count);
        }
        if rules.lockup > 0 && from_investor.is_none() {
            let mut locked = amount;
            if from == Some(&pool) {
                let escrowed = read_escrowed(e, to);
                let returned = escrowed.min(amount);
                if returned > 0 {
                    write_escrowed(e, to, escrowed - returned);
                    locked -= returned;
                }
            }
            if locked > 0 {
                add_lot(e, to, locked, rules.lockup);
            }
        }
    }
}

/// The pool admin takes shares back. It ignores the lockup: it is the same power
/// the pool admin has in any pool whose shares are not locked for changes.
pub fn before_clawback(e: &Env, from: &Address, amount: i128) {
    if read_rules(e).is_none() || amount == 0 || *from == read_admin(e) || is_distributor(e, from) {
        return;
    }
    if amount == read_balance(e, from) {
        write_holder_count(e, read_holder_count(e) - 1);
    }
}
