use soroban_sdk::{contracttype, Address, Env, IntoVal, Val};

use crate::errors::Error;

const DAY_IN_LEDGERS: u32 = 17280;

const INSTANCE_BUMP_AMOUNT: u32 = 7 * DAY_IN_LEDGERS;
const INSTANCE_LIFETIME_THRESHOLD: u32 = INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS;

const PERSISTENT_BUMP_AMOUNT: u32 = 30 * DAY_IN_LEDGERS;
const PERSISTENT_LIFETIME_THRESHOLD: u32 = PERSISTENT_BUMP_AMOUNT - DAY_IN_LEDGERS;

/// How long a depositor must wait between announcing an exit and taking the
/// money out. Without it an operator could pull the collateral the moment
/// before a payment falls due, which would make the whole thing decorative.
pub const WITHDRAW_NOTICE_SECONDS: u64 = 7 * 24 * 60 * 60;

pub const MIN_LIQUIDATION_EVENTS: u32 = 1;
pub const MAX_LIQUIDATION_EVENTS: u32 = 3;

fn bump_instance(e: &Env) {
    e.storage()
        .instance()
        .extend_ttl(INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
}

fn bump_persistent<K>(e: &Env, key: &K)
where
    K: IntoVal<Env, Val>,
{
    e.storage()
        .persistent()
        .extend_ttl(key, PERSISTENT_LIFETIME_THRESHOLD, PERSISTENT_BUMP_AMOUNT);
}

#[contracttype]
pub enum DataKey {
    Admin,
    PendingAdmin,
    /// Allow-list entry. Mirrors the accepted-token list managed from
    /// admin.dobprotocol.com, but the on-chain copy is the one that binds.
    AllowedToken(Address),
    /// One collateral position per pool, keyed by the splitter address.
    Position(Address),
}

/// A collateral position, and the promise it backs.
///
/// Everything from `first_distribution_time` down is a *snapshot*, taken when
/// the collateral was posted. It is deliberately not re-read from the splitter:
/// the pool admin can rewrite their own schedule, and if the vault followed
/// along, missing a payment could be undone by editing the calendar.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct Position {
    pub pool: Address,
    pub depositor: Address,
    pub token: Address,

    /// Everything ever put in, including top-ups. Informational.
    pub deposited: i128,
    /// Still backing the promise. The depositor can take this back, on notice.
    pub remaining: i128,
    /// Taken from the operator and owed to the pool's shareholders. Never
    /// withdrawable, whatever happens to the pool afterwards.
    pub seized: i128,

    /// Missed payments needed to unlock each liquidation event.
    pub miss_threshold: u32,
    /// How many slices the collateral is cut into (1..=3).
    pub events_total: u32,
    pub events_executed: u32,

    // ── frozen schedule terms ────────────────────────────────────────────
    pub first_distribution_time: u64,
    pub interval_seconds: u64,
    pub total_distributions: u32,
    /// Slots already due when the collateral was posted. The collateral backs
    /// the schedule *from here forward*; it is not a retroactive fine.
    pub slots_due_at_deposit: u32,
    /// Slots the pool had already paid for when the collateral was posted, so
    /// that only payments promised *after* the deposit are measured.
    pub covered_at_deposit: u32,

    pub created_at: u64,
    /// 0 when no exit is pending.
    pub withdraw_announced_at: u64,
}

// ============================================================================
// Admin
// ============================================================================

pub fn has_admin(e: &Env) -> bool {
    bump_instance(e);
    e.storage().instance().has(&DataKey::Admin)
}

pub fn read_admin(e: &Env) -> Result<Address, Error> {
    bump_instance(e);
    e.storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(Error::NotInitialized)
}

pub fn write_admin(e: &Env, admin: &Address) {
    bump_instance(e);
    e.storage().instance().set(&DataKey::Admin, admin);
}

pub fn require_admin(e: &Env) -> Result<Address, Error> {
    let admin = read_admin(e)?;
    admin.require_auth();
    Ok(admin)
}

pub fn read_pending_admin(e: &Env) -> Option<Address> {
    bump_instance(e);
    e.storage().instance().get(&DataKey::PendingAdmin)
}

pub fn write_pending_admin(e: &Env, admin: &Address) {
    bump_instance(e);
    e.storage().instance().set(&DataKey::PendingAdmin, admin);
}

pub fn clear_pending_admin(e: &Env) {
    bump_instance(e);
    e.storage().instance().remove(&DataKey::PendingAdmin);
}

// ============================================================================
// Allow-list
// ============================================================================

pub fn is_token_allowed(e: &Env, token: &Address) -> bool {
    let key = DataKey::AllowedToken(token.clone());
    let allowed = e.storage().persistent().get(&key).unwrap_or(false);
    if allowed {
        bump_persistent(e, &key);
    }
    allowed
}

pub fn set_token_allowed(e: &Env, token: &Address, allowed: bool) {
    let key = DataKey::AllowedToken(token.clone());
    if allowed {
        e.storage().persistent().set(&key, &true);
        bump_persistent(e, &key);
    } else {
        e.storage().persistent().remove(&key);
    }
}

// ============================================================================
// Positions
// ============================================================================

pub fn get_position(e: &Env, pool: &Address) -> Option<Position> {
    let key = DataKey::Position(pool.clone());
    let position: Option<Position> = e.storage().persistent().get(&key);
    if position.is_some() {
        bump_persistent(e, &key);
    }
    position
}

pub fn require_position(e: &Env, pool: &Address) -> Result<Position, Error> {
    get_position(e, pool).ok_or(Error::PositionNotFound)
}

pub fn save_position(e: &Env, position: &Position) {
    let key = DataKey::Position(position.pool.clone());
    e.storage().persistent().set(&key, position);
    bump_persistent(e, &key);
}

pub fn remove_position(e: &Env, pool: &Address) {
    e.storage().persistent().remove(&DataKey::Position(pool.clone()));
}
