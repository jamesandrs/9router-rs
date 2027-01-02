//! `WorkBuddy` usage: the gateway publishes no usage
//! endpoint for third-party clients, so the quota read
//! answers the bare named message (Go usage dispatch) —
//! never a fabricated balance, never a dial.

use serde_json::{Value, json};

use super::spec;
use crate::state::AppState;

/// Live quota for one connection (`GET /api/usage/{id}`).
pub(crate) fn usage_for(state: &AppState, id: &str) -> Result<Value, String> {
    let creds = crate::checkin::account_by_id(state, id).ok_or("connection not found")?;
    // Removed-provider rows never dial: unknown here.
    spec(&creds.provider).ok_or("unknown buddy provider")?;
    Ok(json!({
        "message": "WorkBuddy publishes no usage endpoint for third-party clients."
    }))
}
