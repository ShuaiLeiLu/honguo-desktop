use serde_json::{json, Value};

/// Tray hidden/visible state and notification preference mirroring main.js.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    pub hidden: bool,
    pub tray_available: bool,
    pub notifications_enabled: bool,
}
impl Default for TrayState {
    fn default() -> Self {
        Self {
            hidden: false,
            tray_available: true,
            notifications_enabled: true,
        }
    }
}
impl TrayState {
    pub fn hide(&mut self) -> bool {
        if !self.tray_available {
            return false;
        }
        self.hidden = true;
        true
    }
    pub fn show(&mut self) {
        self.hidden = false;
    }
    pub fn set_notifications(&mut self, enabled: bool) {
        self.notifications_enabled = enabled;
    }
    pub fn should_notify(&self) -> bool {
        !self.hidden && self.notifications_enabled
    }
}

/// Power-save blocker state. Starting is idempotent; the same token is returned
/// while active so shutdown releases exactly one blocker.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PowerState {
    active_reason: Option<String>,
}
impl PowerState {
    pub fn start(&mut self, reason: &str) -> bool {
        if self.active_reason.is_some() {
            return false;
        }
        self.active_reason = Some(reason.to_string());
        true
    }
    pub fn stop(&mut self) -> bool {
        self.active_reason.take().is_some()
    }
    pub fn is_active(&self) -> bool {
        self.active_reason.is_some()
    }
    pub fn reason(&self) -> Option<&str> {
        self.active_reason.as_deref()
    }
}

/// Single-instance handoff state.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SingleInstance {
    pub locked: bool,
    pub pending_activate: bool,
}
impl SingleInstance {
    pub fn acquire(&mut self) -> bool {
        if self.locked {
            self.pending_activate = true;
            false
        } else {
            self.locked = true;
            true
        }
    }
    pub fn consume_activate(&mut self) -> bool {
        std::mem::take(&mut self.pending_activate)
    }
    pub fn release(&mut self) {
        self.locked = false;
        self.pending_activate = false;
    }
}

pub fn notification_payload(title: &str, body: &str, silent: bool) -> Value {
    json!({"title": title, "body": body, "silent": silent})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_and_notifications() {
        let mut t = TrayState::default();
        assert_eq!(t.hide(), true);
        assert_eq!(t.should_notify(), false);
        t.show();
        assert_eq!(t.should_notify(), true);
        t.set_notifications(false);
        assert_eq!(t.should_notify(), false);
        let mut unavailable = TrayState {
            tray_available: false,
            ..Default::default()
        };
        assert_eq!(unavailable.hide(), false);
    }

    #[test]
    fn power_and_single_instance() {
        let mut p = PowerState::default();
        assert_eq!(p.start("playback"), true);
        assert_eq!(p.start("download"), false);
        assert_eq!(p.reason(), Some("playback"));
        assert_eq!(p.stop(), true);
        assert_eq!(p.stop(), false);
        assert_eq!(p.is_active(), false);
        let mut s = SingleInstance::default();
        assert!(s.acquire());
        assert!(!s.acquire());
        assert!(s.consume_activate());
        assert!(!s.consume_activate());
        s.release();
        assert!(s.acquire());
    }
}
