//! `OAuth` account management: enable/disable, rename,
//! reorder, delete for dashboard rows. Split from
//! `oauth.rs` (sealed-token storage) for the file-size rule.

use serde_json::{Map, Value};

use super::OpError;
use super::store::Store;
use crate::dashboard::api::{format_rfc3339, parse_media_bool};

impl Store {
    /// Whether an `OAuth` connection with this id exists
    /// (update/delete/reorder dispatch).
    ///
    /// # Errors
    /// Store read failure.
    pub fn has_oauth_connection(&self, id: &str) -> Result<bool, OpError> {
        Ok(self.oauth_provider(id)?.is_some())
    }

    /// `PUT /api/connections/{id}` for an `OAuth` account:
    /// enable/disable (`isActive` bool/1/0), rename, and
    /// priority. A credential or proxy-pool binding is
    /// refused, never stored — reconnect replaces tokens.
    /// Returns the resulting active flag, `None` when the
    /// id is not an `OAuth` connection.
    ///
    /// # Errors
    /// Refused field (400) or store failure.
    pub fn oauth_update_connection(
        &mut self,
        id: &str,
        payload: &Map<String, Value>,
        now_ms: i64,
    ) -> Result<Option<bool>, OpError> {
        self.ensure_oauth_schema()?;
        let row = self.conn.query_row(
            "SELECT name,isActive,priority FROM oauth_connections WHERE id=?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        );
        let (name, active, priority) = match row {
            Ok(tuple) => tuple,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
            Err(e) => return Err(OpError::message(500, &e.to_string())),
        };
        if payload
            .get("apiKey")
            .and_then(Value::as_str)
            .is_some_and(|key| !key.trim().is_empty())
        {
            return Err(OpError::message(
                400,
                "apiKey cannot replace an OAuth token; reconnect the account instead",
            ));
        }
        if payload
            .get("proxyPoolId")
            .and_then(Value::as_str)
            .is_some_and(|pool| !pool.trim().is_empty() && pool.trim() != "__none__")
        {
            return Err(OpError::message(400, "Proxy pool not found"));
        }
        let name = payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(&name)
            .to_string();
        let active = payload
            .get("isActive")
            .and_then(parse_media_bool)
            .unwrap_or(active != 0);
        let priority = payload
            .get("priority")
            .and_then(Value::as_i64)
            .filter(|value| *value > 0)
            .unwrap_or(priority);
        self.backup()?;
        self.conn
            .execute(
                "UPDATE oauth_connections SET name=?1,isActive=?2,priority=?3,\
                 updatedAt=?4 WHERE id=?5",
                rusqlite::params![
                    name,
                    i64::from(active),
                    priority,
                    format_rfc3339(now_ms),
                    id
                ],
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        Ok(Some(active))
    }

    /// `DELETE /api/connections/{id}` for an `OAuth`
    /// account. Returns whether a row was removed.
    ///
    /// # Errors
    /// Store failure.
    pub fn oauth_delete_connection(&mut self, id: &str) -> Result<bool, OpError> {
        self.ensure_oauth_schema()?;
        self.backup()?;
        let removed = self
            .conn
            .execute("DELETE FROM oauth_connections WHERE id=?1", [id])
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        Ok(removed > 0)
    }

    /// `POST /api/connections/{id}/reorder` for an `OAuth`
    /// account: swap with the neighbour inside its provider
    /// pool and renumber 1..N in one pass. Returns the
    /// provider's sanitized rows in the new order, `None`
    /// when the id is not an `OAuth` connection.
    ///
    /// # Errors
    /// Store failure.
    pub fn oauth_reorder_connection(
        &mut self,
        id: &str,
        direction: &str,
        now_ms: i64,
    ) -> Result<Option<Vec<Value>>, OpError> {
        self.ensure_oauth_schema()?;
        let Some(provider) = self.oauth_provider(id)? else {
            return Ok(None);
        };
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id FROM oauth_connections WHERE provider=?1 \
                 ORDER BY priority, createdAt, rowid",
            )
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        let mut order: Vec<String> = stmt
            .query_map([&provider], |r| r.get::<_, String>(0))
            .map_err(|e| OpError::message(500, &e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| OpError::message(500, &e.to_string()))?;
        drop(stmt);
        let pos = order.iter().position(|row| row == id).unwrap_or(0);
        let swap_with = if direction == "up" {
            pos.checked_sub(1)
        } else if pos + 1 < order.len() {
            Some(pos + 1)
        } else {
            None
        };
        if let Some(other) = swap_with {
            order.swap(pos, other);
        }
        self.backup()?;
        for (index, row_id) in order.iter().enumerate() {
            self.conn
                .execute(
                    "UPDATE oauth_connections SET priority=?1,updatedAt=?2 WHERE id=?3",
                    rusqlite::params![
                        i64::try_from(index + 1).unwrap_or(i64::MAX),
                        format_rfc3339(now_ms),
                        row_id
                    ],
                )
                .map_err(|e| OpError::message(500, &e.to_string()))?;
        }
        let rows = self
            .oauth_rows(now_ms)?
            .into_iter()
            .filter(|row| row["provider"].as_str() == Some(provider.as_str()))
            .collect();
        Ok(Some(rows))
    }
}
