use soroban_sdk::{symbol_short, Address, Env};

use crate::{errors::Error, storage};

/// **ADMIN ONLY** Add or remove a token from the accepted-collateral list.
///
/// The admin panel keeps its own list for the UI; this is the copy that
/// actually gates a deposit. De-listing a token does not disturb positions
/// already backed by it — it only stops new ones.
pub fn set_token_allowed(env: Env, token: Address, allowed: bool) -> Result<(), Error> {
    storage::require_admin(&env)?;
    storage::set_token_allowed(&env, &token, allowed);

    env.events()
        .publish((symbol_short!("tok_allow"), token), allowed);

    Ok(())
}
