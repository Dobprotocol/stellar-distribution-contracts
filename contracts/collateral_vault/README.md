# Collateral Vault

A pool operator promises a distribution schedule. This contract lets them back
that promise with money.

Collateral is posted in one of the tokens the platform accepts. If the pool
stops distributing, **anyone** can seize a slice of the collateral and push it
into the pool as the distribution that was not made. Shareholders claim it
through the splitter exactly as they claim any other round.

## The terms

Set once, at deposit, by whoever posts the collateral:

| Parameter | Meaning | Range |
|---|---|---|
| `miss_threshold` | Missed payments needed to unlock each liquidation event | ≥ 1 |
| `events_total` | How many slices the collateral is cut into | 1 – 3 |

They are the operator's call — terms of the offer, like the APR — and they are
public before anyone enters the pool. What the contract guarantees is that they
**cannot be changed afterwards**. An operator who sees a liquidation coming
cannot raise the threshold to escape it.

Liquidation escalates rather than firing all at once. With `miss_threshold = 3`
and `events_total = 3`:

```
missed:  1  2  3  4  5  6  7  8  9
seized:        ⅓           ⅓     ⅓
```

An operator who catches up stops losing collateral: the count is
*missed payments outstanding*, not *payments ever missed*.

## Two things that would otherwise break it

**The operator owns the calendar.** They are the splitter's admin, so they can
call `disable_schedule()` or re-run `set_schedule()`. If the vault read the
schedule live, either call would erase every missed payment. So the vault
snapshots the schedule's *terms* when the collateral is posted and reads only
`last_distribution_time` from the chain — the field that moves when, and only
when, a round is actually opened. The slots whose due date it has passed are the
slots that were paid. Switching the schedule off does not stop the clock, and
rewriting the calendar does not move the frozen one. The single way down is to
pay.

An earlier cut read `completed_distributions` instead. That counter only moves
for `trigger_scheduled_distribution`, and the platform distributes through
`create_distribution` / the snapshot round — so an operator paying every cuota on
time through the normal door would have been read as paying nothing, and
liquidated for it.

**The operator can refuse the payout.** So seizing and paying are two calls.
`liquidate` moves a slice out of the operator's reach and records it as owed to
the pool; it touches no other contract and cannot be blocked. `push_to_pool`
then hands it over — and what that means depends on the pool:

- **Live-balance pool** — transfer and distribute in one atomic step. If the
  splitter refuses to open a round the transfer rolls back and the money stays
  in the vault, where anyone can retry it later. Returns the round id.
- **Snapshot pool** — transfer only, returning `None`. A snapshot round needs a
  Merkle root computed off-chain over the holders; nothing on-chain can produce
  one, which is exactly why `trigger_scheduled_distribution` is disabled there.
  The collateral still leaves the operator's reach and lands in the pool's
  distributable balance, and an un-allocated balance leaves a splitter through a
  distribution or not at all. `push_to_pool_snapshot(pool, root)` opens that
  round in the same signature the pool admin already gives for every other
  distribution.

Seized collateral is never returned to the depositor, whatever happens to the
pool afterwards.

## Entry points

| Function | Who | What |
|---|---|---|
| `deposit_collateral(pool, depositor, token, amount, miss_threshold, events_total)` | depositor | Post collateral |
| `top_up(pool, from, amount)` | anyone | Raise the cover; spreads over the events still to come |
| `liquidate(pool)` | **anyone** | Seize the next slice |
| `push_to_pool(pool)` | **anyone** | Pay seized collateral to shareholders |
| `push_to_pool_admin(pool)` | anyone, pool admin must sign | Same, for a schedule that has already finished |
| `push_to_pool_snapshot(pool, merkle_root)` | anyone, pool admin must sign | Same, opening the Merkle round a snapshot pool needs |
| `announce_withdraw(pool)` / `withdraw_collateral(pool)` | depositor | Exit, after 7 days' notice |
| `cancel_withdraw(pool)` | depositor | Call off an exit |
| `set_token_allowed(token, allowed)` | vault admin | Accepted-collateral list |

Reads: `get_position`, `get_missed`, `is_liquidatable`, `get_next_slice`,
`get_misses_until_next`, `is_token_allowed`, `get_admin`.

The allow-list mirrors the token list managed from admin.dobprotocol.com, but
the on-chain copy is the one that gates a deposit. De-listing a token stops new
positions; it does not disturb existing ones.

## What a pool needs before it can be backed

- **An on-chain schedule** (`set_schedule`), enabled. Today's pools keep their
  calendar off-chain, in `pool_distribution_dates` — which this contract cannot
  read and should not be asked to trust. The operator commits the schedule
  on-chain as part of posting collateral.
Snapshot pools — which is what the wizard creates — are supported; see above for
what `push_to_pool` does there.

## Known limits

- The splitter charges its usual 0.5% distribution commission on liquidated
  collateral, same as on any other round.
- On a snapshot pool, delivering the collateral does not by itself clear the
  missed cuota — only a round does, because only a round updates
  `last_distribution_time`. So the slices can be seized one after another while
  the delivered money waits in the pool for someone to open the round with the
  root. Nothing is lost; it is a reason for the UI to prompt the admin (or us)
  to call `push_to_pool_snapshot` promptly.
- Any round counts as payment, whatever token and whatever amount. The contract
  cannot know what was *owed* — a one-unit round of a junk token bumps
  `last_distribution_time` like a real one. The schedule has always had that
  latitude; the shareholders see the amount.
- `push_to_pool_admin` cannot be called from `stellar contract invoke`. It
  reaches `create_distribution`, whose `admin.require_auth()` lands one frame
  below the vault, and a source-account signature only authorizes the *root*
  invocation. That nested authorization needs its own signed
  `SorobanAuthorizationEntry` — which Freighter and the backend produce
  (`authorizeEntry`) and the CLI does not. The permissionless path
  (`liquidate` + `push_to_pool`) has no such constraint; it is the one the
  design rests on, and the one the testnet E2E exercises end to end.
- Base/EVM is not covered. Since the 2026-08 audit `DistributionPoolV2.createDistribution`
  is owner-only unless `setPublicDistribution(true)`, so the equivalent
  permissionless door has to be confirmed before porting.

## Tests

```bash
cargo test -p collateral-vault              # 38 tests, stand-in splitter
bash scripts/e2e_testnet_collateral.sh      # ~10 min, real splitter_v2 on testnet
```

The suite runs against a stand-in splitter. The cases that matter are all about
a *hostile* pool — a schedule switched off mid-flight, a counter reset to zero,
a trigger that refuses — and a mock is the only way to put a splitter in those
states on demand.

The testnet script is the other half: it posts collateral against a real
`splitter_v2`, then waits out actual 60-second distribution slots instead of
warping a clock. That is what makes it slow, and also what makes it worth
running — the escalation, the operator switching the schedule off mid-flight,
and a stranger with no role in the pool doing the liquidating are all things a
mock can be talked into and a live chain cannot.
