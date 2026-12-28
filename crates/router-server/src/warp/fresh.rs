//! Force-fresh-registration rotation (/64 reset) and
//! the egress epoch Zen identity binds to. Split from
//! `supervisor.rs` (file-size bound); same `Supervisor`
//! impl, no behavior of its own.

use std::sync::Arc;

use anyhow::{Context, bail};
use router_core::config_store::WarpConfig;

use super::register;
use super::supervisor::{Inner, Supervisor, is_burnt, now_unix};

impl Supervisor {
    /// Force-fresh-registration rotation (/64 reset):
    /// register a brand-new Warp device (free pool slot,
    /// else recycle a non-active slot's credentials) and
    /// swap to it. CONNECT-IP egress follows the
    /// registration /64, so this is the only rotation
    /// that guarantees leaving a quota-shared /64.
    /// Registration cooldown is checked BEFORE any
    /// credential is discarded and fails closed with the
    /// old egress kept; a sampled duplicate/burnt egress
    /// retries one more fresh registration, then fails
    /// closed. Spares (old registrations) are dropped.
    pub(super) async fn rotate_fresh(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        reason: &str,
    ) -> anyhow::Result<()> {
        if let Some(until) = register::cooldown_until(&self.cooldown_path()) {
            bail!(
                "warp fresh registration blocked: registration cooldown until unix {until} (fail-closed)"
            );
        }
        let current_ip = inner
            .active
            .as_ref()
            .map_or_else(String::new, |active| active.trace.ip.clone());
        let now = now_unix();
        inner.persisted.burnt.retain(|_, expiry| *expiry > now);
        let region_cap = if config.region_strict { 2 } else { 1 };
        for attempt in 0..2 {
            let slot = self.fresh_slot(inner);
            let path = self.pool_path(slot);
            if path.exists() {
                // Recycle: discard the old registration
                // only after the cooldown check above.
                std::fs::remove_file(&path)
                    .with_context(|| format!("warp recycle pool slot {slot}"))?;
            }
            let candidate = self
                .build_capped(config, slot, config.sample_egress(), region_cap)
                .await
                .context("warp fresh registration rotation failed (fail-closed)")?;
            let ip = candidate.trace.ip.clone();
            let bad = config.sample_egress()
                && (ip == current_ip
                    || (config.burnt_ledger() && is_burnt(&inner.persisted, &ip, now_unix())));
            if bad && attempt == 0 {
                tracing::warn!(egress = %ip, slot, "fresh registration sampled duplicate/burnt egress; registering again");
                continue;
            }
            if bad {
                bail!("warp fresh registration still duplicate/burnt egress {ip} (fail-closed)");
            }
            tracing::info!(egress = %ip, slot, "warp rotation: fresh registration (/64 reset)");
            self.accept(inner, config, candidate, reason);
            return Ok(());
        }
        bail!("warp fresh registration rotation exhausted (fail-closed)")
    }

    /// Slot for a fresh registration: first unused slot
    /// (pool replenish, cap 16), else recycle the next
    /// slot that is neither active nor a ready spare.
    fn fresh_slot(&self, inner: &Inner) -> usize {
        if let Some(slot) = (0..16).find(|index| !self.pool_path(*index).exists()) {
            return slot;
        }
        let active = inner.active.as_ref().map_or(0, |a| a.pool_index);
        (1..16)
            .map(|offset| (active + offset) % 16)
            .find(|slot| inner.spares.iter().all(|spare| spare.pool_index != *slot))
            .unwrap_or((active + 1) % 16)
    }

    /// Current egress epoch: 48-bit salted hash of the
    /// rotation counter + sampled egress + pool slot.
    /// Changes on every accepted rotation and on a fresh
    /// initial generation; stable within one egress.
    /// Zen identity binds to it (fresh session per epoch)
    /// without the raw egress ever entering identity
    /// state or logs.
    pub async fn egress_epoch(&self) -> u64 {
        let inner = self.inner.lock().await;
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        mix(&inner.persisted.rotations.to_le_bytes());
        mix(inner.persisted.last_egress.as_bytes());
        mix(&inner.persisted.pool_index.to_le_bytes());
        hash & ((1u64 << 48) - 1)
    }
}
