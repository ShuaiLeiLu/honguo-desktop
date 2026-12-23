//! App race host health picker and spare anonymous device pool compatible with
//! `src/native/app-race-source.js` (host selection and device rotation primitives).

use serde_json::Value;

pub const DEFAULT_EDGE_HOSTS: [&str; 13] = [
    "api5-normal-sinfonlineb.fqnovel.com",
    "api5-normal-sinfonlinea.fqnovel.com",
    "api5-normal-sinfonlinec.fqnovel.com",
    "api5-normal-hl.fqnovel.com",
    "api5-normal-lf.fqnovel.com",
    "api5-normal-lq.fqnovel.com",
    "api5-normal.fqnovel.com",
    "api3-normal-hl.fqnovel.com",
    "api3-normal-lq.fqnovel.com",
    "api3-normal-lf.fqnovel.com",
    "api3-normal-sinfonlinea.fqnovel.com",
    "api3-normal.fqnovel.com",
    "api-hl.fqnovel.com",
];

pub const PRELOAD_EDGE_HOSTS: [&str; 5] = [
    "reading.snssdk.com",
    "api5-normal-sinfonlineb.fqnovel.com",
    "api5-normal-hl.fqnovel.com",
    "api5-normal-lf.fqnovel.com",
    "api5-normal-lq.fqnovel.com",
];

pub const DEFAULT_ROUTE_KINDS: [&str; 4] = ["video_tab", "preload", "player", "model"];
pub const DEFAULT_MAX_DEVICES: usize = 5;
pub const DEFAULT_HEDGE_DELAYS_MS: [u64; 3] = [0, 380, 950];
pub const DEFAULT_REGISTER_PACING_MS: u64 = 4000;
pub const DEFAULT_DEVICE_COOLDOWN_MS: u64 = 45000;
pub const DEFAULT_HOST_BASE_COOLDOWN_MS: u64 = 15000;
pub const DEFAULT_HOST_MAX_COOLDOWN_MS: u64 = 60000;
pub const DEFAULT_ROUTE_COOLDOWN_MS: u64 = 10 * 60 * 1000;
pub const DEFAULT_MODEL_CACHE_TTL_MS: u64 = 2 * 60 * 1000;
pub const DEFAULT_MODEL_CACHE_MAX: usize = 64;

#[derive(Clone)]
struct HostStat {
    host: String,
    #[allow(dead_code)]
    ok: u64,
    #[allow(dead_code)]
    fails: u64,
    consecutive_fails: u32,
    ewma_ms: f64,
    cooldown_until: u64,
}

pub struct HostPicker {
    edge_hosts: Vec<String>,
    preload_hosts: Vec<String>,
    base_cooldown_ms: u64,
    max_cooldown_ms: u64,
    stats: Vec<HostStat>,
    last_winner: String,
}

impl HostPicker {
    pub fn new(
        edge_hosts: Vec<String>,
        preload_hosts: Vec<String>,
        base_cooldown_ms: u64,
        max_cooldown_ms: u64,
    ) -> Self {
        Self {
            edge_hosts,
            preload_hosts,
            base_cooldown_ms,
            max_cooldown_ms,
            stats: Vec::new(),
            last_winner: String::new(),
        }
    }

    pub fn default_hosts() -> Self {
        Self::new(
            DEFAULT_EDGE_HOSTS.iter().map(|s| s.to_string()).collect(),
            PRELOAD_EDGE_HOSTS.iter().map(|s| s.to_string()).collect(),
            DEFAULT_HOST_BASE_COOLDOWN_MS,
            DEFAULT_HOST_MAX_COOLDOWN_MS,
        )
    }

    fn ensure_stat(&mut self, host: &str) {
        if !self.stats.iter().any(|s| s.host == host) {
            self.stats.push(HostStat {
                host: host.to_string(),
                ok: 0,
                fails: 0,
                consecutive_fails: 0,
                ewma_ms: 0.0,
                cooldown_until: 0,
            });
        }
    }

    pub fn mark_good(&mut self, host: &str, elapsed_ms: Option<f64>) {
        self.ensure_stat(host);
        let sample = elapsed_ms
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0)
            .max(1.0);
        let stat = self.stats.iter_mut().find(|s| s.host == host).unwrap();
        stat.ok += 1;
        stat.consecutive_fails = 0;
        stat.cooldown_until = 0;
        if stat.ewma_ms != 0.0 {
            stat.ewma_ms = (stat.ewma_ms * 0.65 + sample * 0.35 + 0.5).floor();
        } else {
            stat.ewma_ms = sample;
        }
        self.last_winner = host.to_string();
    }

    pub fn mark_bad(&mut self, host: &str, now_ms: u64) {
        self.ensure_stat(host);
        let max_cd = self.max_cooldown_ms;
        let base_cd = self.base_cooldown_ms;
        let stat = self.stats.iter_mut().find(|s| s.host == host).unwrap();
        stat.fails += 1;
        stat.consecutive_fails += 1;
        let exp = 2u64.pow((stat.consecutive_fails - 1).min(3));
        let backoff = (base_cd.saturating_mul(exp)).min(max_cd);
        stat.cooldown_until = now_ms.saturating_add(backoff);
        if self.last_winner == host {
            self.last_winner.clear();
        }
    }

    pub fn order(&mut self, route_kind: &str, now_ms: u64) -> Vec<String> {
        let pool: Vec<String> = if route_kind == "preload" {
            self.preload_hosts.clone()
        } else {
            self.edge_hosts.clone()
        };
        for host in &pool {
            self.ensure_stat(host);
        }
        let snapshots: Vec<HostStat> = pool
            .iter()
            .map(|h| self.stats.iter().find(|s| &s.host == h).unwrap().clone())
            .collect();
        let mut healthy: Vec<HostStat> = snapshots
            .iter()
            .filter(|s| s.cooldown_until <= now_ms)
            .cloned()
            .collect();
        let mut cooling: Vec<HostStat> = snapshots
            .iter()
            .filter(|s| s.cooldown_until > now_ms)
            .cloned()
            .collect();
        let winner = self.last_winner.clone();
        healthy.sort_by(|a, b| {
            if a.host == winner {
                return std::cmp::Ordering::Less;
            }
            if b.host == winner {
                return std::cmp::Ordering::Greater;
            }
            let a_has = a.ewma_ms != 0.0;
            let b_has = b.ewma_ms != 0.0;
            if a_has && b_has {
                return a
                    .ewma_ms
                    .partial_cmp(&b.ewma_ms)
                    .unwrap_or(std::cmp::Ordering::Equal);
            }
            if a_has {
                return std::cmp::Ordering::Less;
            }
            if b_has {
                return std::cmp::Ordering::Greater;
            }
            let ia = pool.iter().position(|h| h == &a.host).unwrap_or(0);
            let ib = pool.iter().position(|h| h == &b.host).unwrap_or(0);
            ia.cmp(&ib)
        });
        cooling.sort_by_key(|s| s.cooldown_until);
        healthy.into_iter().chain(cooling).map(|s| s.host).collect()
    }

    pub fn reset(&mut self) {
        self.stats.clear();
        self.last_winner.clear();
    }

    pub fn last_winner(&self) -> &str {
        &self.last_winner
    }
}

#[derive(Clone)]
struct DeviceSlot {
    identity: Value,
    cooldown_until: u64,
    fail_count: u32,
    evicted: bool,
    last_used_at: u64,
}

pub struct SpareDevicePool {
    slots: Vec<DeviceSlot>,
    max_devices: usize,
    register_pacing_ms: u64,
    cooldown_ms: u64,
    evict_after_hard_fails: u32,
    last_register_at: u64,
}

impl SpareDevicePool {
    pub fn new(
        max_devices: usize,
        register_pacing_ms: u64,
        cooldown_ms: u64,
        evict_after_hard_fails: u32,
    ) -> Self {
        Self {
            slots: Vec::new(),
            max_devices,
            register_pacing_ms,
            cooldown_ms,
            evict_after_hard_fails,
            last_register_at: 0,
        }
    }

    pub fn default_pool() -> Self {
        Self::new(
            DEFAULT_MAX_DEVICES,
            DEFAULT_REGISTER_PACING_MS,
            DEFAULT_DEVICE_COOLDOWN_MS,
            2,
        )
    }

    fn is_healthy(slot: &DeviceSlot, ts: u64) -> bool {
        !slot.evicted && slot.cooldown_until <= ts
    }

    pub fn active_count(&self) -> usize {
        self.slots.iter().filter(|s| !s.evicted).count()
    }

    pub fn size(&self) -> usize {
        self.active_count()
    }

    pub fn acquire<F>(
        &mut self,
        prefer_slot: i64,
        exclude: &[usize],
        now_ms: u64,
        mut register: F,
    ) -> Result<(usize, Value), String>
    where
        F: FnMut() -> Result<Value, String>,
    {
        if prefer_slot >= 0 {
            let idx = prefer_slot as usize;
            if idx < self.slots.len()
                && !exclude.contains(&idx)
                && Self::is_healthy(&self.slots[idx], now_ms)
            {
                self.slots[idx].last_used_at = now_ms;
                return Ok((idx, self.slots[idx].identity.clone()));
            }
        }
        for i in 0..self.slots.len() {
            if exclude.contains(&i) {
                continue;
            }
            if Self::is_healthy(&self.slots[i], now_ms) {
                self.slots[i].last_used_at = now_ms;
                return Ok((i, self.slots[i].identity.clone()));
            }
        }
        let evicted_idx = self.slots.iter().position(|s| s.evicted);
        let can_register_more = (self.active_count() < self.max_devices || evicted_idx.is_some())
            && (self.active_count() == 0
                || now_ms.saturating_sub(self.last_register_at) >= self.register_pacing_ms);
        if can_register_more {
            self.last_register_at = now_ms;
            let identity = register()?;
            let next_slot = DeviceSlot {
                identity: identity.clone(),
                cooldown_until: 0,
                fail_count: 0,
                evicted: false,
                last_used_at: now_ms,
            };
            if let Some(reuse) = self.slots.iter().position(|s| s.evicted) {
                self.slots[reuse] = next_slot;
                return Ok((reuse, identity));
            }
            let idx = self.slots.len();
            self.slots.push(next_slot);
            return Ok((idx, identity));
        }
        // Fall back to least-recently-cooled non-evicted device.
        let mut candidates: Vec<(usize, u64)> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(idx, slot)| !slot.evicted && !exclude.contains(idx))
            .map(|(idx, slot)| (idx, slot.cooldown_until))
            .collect();
        candidates.sort_by_key(|(_, cd)| *cd);
        if let Some((idx, _)) = candidates.first().copied() {
            self.slots[idx].last_used_at = now_ms;
            return Ok((idx, self.slots[idx].identity.clone()));
        }
        if let Some(any_live) = self.slots.iter().position(|s| !s.evicted) {
            self.slots[any_live].last_used_at = now_ms;
            return Ok((any_live, self.slots[any_live].identity.clone()));
        }
        let identity = register()?;
        let next_slot = DeviceSlot {
            identity: identity.clone(),
            cooldown_until: 0,
            fail_count: 0,
            evicted: false,
            last_used_at: now_ms,
        };
        if !self.slots.is_empty() {
            self.slots[0] = next_slot;
            return Ok((0, identity));
        }
        self.slots.push(next_slot);
        Ok((0, identity))
    }

    pub fn mark_good(&mut self, slot_index: usize) {
        if let Some(slot) = self.slots.get_mut(slot_index) {
            if !slot.evicted {
                slot.fail_count = 0;
                slot.cooldown_until = 0;
            }
        }
    }

    pub fn mark_bad(&mut self, slot_index: usize, hard: bool, now_ms: u64) {
        let cooldown_ms = self.cooldown_ms;
        let evict_after = self.evict_after_hard_fails;
        if let Some(slot) = self.slots.get_mut(slot_index) {
            if slot.evicted {
                return;
            }
            slot.fail_count += 1;
            if hard && slot.fail_count >= evict_after {
                slot.evicted = true;
                slot.cooldown_until = now_ms.saturating_add(cooldown_ms);
                return;
            }
            let cd = if hard {
                cooldown_ms
            } else {
                (cooldown_ms + 1) / 2
            };
            slot.cooldown_until = now_ms.saturating_add(cd);
        }
    }

    pub fn reset(&mut self) {
        self.slots.clear();
        self.last_register_at = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn host_picker_prioritizes_fastest_winner_and_demotes_cooling_hosts() {
        let mut clock = 1000u64;
        let mut picker = HostPicker::new(
            vec![
                "h1.fqnovel.com".into(),
                "h2.fqnovel.com".into(),
                "h3.fqnovel.com".into(),
            ],
            vec![],
            10000,
            60000,
        );
        assert_eq!(
            picker.order("player", clock),
            vec!["h1.fqnovel.com", "h2.fqnovel.com", "h3.fqnovel.com"]
        );
        picker.mark_bad("h1.fqnovel.com", clock);
        assert_eq!(picker.order("player", clock)[2], "h1.fqnovel.com");
        picker.mark_good("h3.fqnovel.com", Some(120.0));
        assert_eq!(picker.order("player", clock)[0], "h3.fqnovel.com");
        clock += 15000;
        assert_eq!(picker.order("player", clock)[0], "h3.fqnovel.com");
    }

    #[test]
    fn spare_device_pool_rotates_and_respects_max_devices() {
        let mut clock = 10000u64;
        let mut seq = 0;
        let mut pool = SpareDevicePool::new(2, 1000, 30000, 2);
        let first = pool
            .acquire(-1, &[], clock, || {
                seq += 1;
                Ok(json!({"device_id": format!("1000{seq}"), "iid": format!("2000{seq}")}))
            })
            .unwrap();
        assert_eq!(first.0, 0);
        pool.mark_bad(0, true, clock);
        clock += 2000;
        let second = pool
            .acquire(-1, &[], clock, || {
                seq += 1;
                Ok(json!({"device_id": format!("1000{seq}"), "iid": format!("2000{seq}")}))
            })
            .unwrap();
        assert_eq!(second.0, 1);
        assert_eq!(pool.size(), 2);
        pool.mark_bad(1, true, clock);
        clock += 5000;
        let third = pool
            .acquire(-1, &[], clock, || {
                panic!("must not register a 3rd device");
            })
            .unwrap();
        assert!(third.0 == 0 || third.0 == 1);
        assert_eq!(pool.size(), 2);
    }
}
