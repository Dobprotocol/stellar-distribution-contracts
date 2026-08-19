use soroban_sdk::contracterror;

#[contracterror]
#[derive(Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    // Lifecycle
    NotInitialized = 1,
    AlreadyInitialized = 2,
    Unauthorized = 3,
    NoPendingAdmin = 4,

    // Deposit validation
    TokenNotAllowed = 5,
    InvalidAmount = 6,
    InvalidEventCount = 7,
    InvalidMissThreshold = 8,
    PositionExists = 9,
    PositionNotFound = 10,

    /// The splitter has no usable on-chain schedule, so there is nothing
    /// objective to measure a missed payment against.
    ScheduleNotUsable = 11,
    /// Reserved. Snapshot pools were refused at deposit while the payout had
    /// no path through them; they are supported now (`push_to_pool` delivers
    /// the collateral, `push_to_pool_snapshot` opens the round), so nothing
    /// returns this any more. The number stays taken so the ones below it do
    /// not shift under integrations that already read them.
    SnapshotPoolUnsupported = 12,

    // Liquidation
    NotLiquidatable = 13,
    NothingToSeize = 14,
    AllEventsExecuted = 15,
    NothingToPush = 16,

    // Withdrawal
    WithdrawNotAnnounced = 17,
    WithdrawNoticeActive = 18,
    PoolInDefault = 19,
    NothingToWithdraw = 20,

    // Arithmetic
    Overflow = 21,
}
