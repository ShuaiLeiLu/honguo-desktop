//! Playback anti-sleep controller and platform backends.
//!
//! Mirrors `powerSaveBlocker` usage from `src/native/desktop-ux.js` and
//! `main.js`: starting is idempotent, and the same active blocker is stopped
//! exactly once.

use crate::system::{CommandRunner, SpawnedProcess, SystemCommandRunner};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const KEEP_AWAKE_REASON: &str = "prevent-display-sleep";

pub trait PowerSaveBlockerBackend: Send + Sync {
    fn start(&self, reason: &str) -> Result<u64, String>;
    fn stop(&self, token: u64) -> Result<(), String>;
    fn is_started(&self, token: u64) -> bool;
}

#[derive(Debug, Default)]
pub struct MemoryPowerBackend {
    next: AtomicU64,
    active: Mutex<HashMap<u64, String>>,
}

impl PowerSaveBlockerBackend for MemoryPowerBackend {
    fn start(&self, reason: &str) -> Result<u64, String> {
        let token = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.active
            .lock()
            .unwrap()
            .insert(token, reason.to_string());
        Ok(token)
    }

    fn stop(&self, token: u64) -> Result<(), String> {
        self.active.lock().unwrap().remove(&token);
        Ok(())
    }

    fn is_started(&self, token: u64) -> bool {
        self.active.lock().unwrap().contains_key(&token)
    }
}

#[cfg(windows)]
mod platform_state {
    use std::sync::atomic::{AtomicU64, Ordering};

    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
    const ES_CONTINUOUS: u32 = 0x8000_0000;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    pub fn set_display_awake(active: bool) -> bool {
        static TOKEN: AtomicU64 = AtomicU64::new(0);
        let flags = if active {
            ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED
        } else {
            ES_CONTINUOUS
        };
        let result = unsafe { SetThreadExecutionState(flags) };
        if active {
            TOKEN.fetch_add(1, Ordering::SeqCst);
        }
        result != 0
    }
}

/// Real power-save blocker backend. On Linux/macOS it spawns the platform's
/// inhibitor command through the injectable command runner; on Windows it
/// calls `SetThreadExecutionState` directly.
pub struct SystemPowerBackend {
    runner: Arc<dyn CommandRunner>,
    platform: String,
    next: AtomicU64,
    processes: Mutex<HashMap<u64, Arc<dyn SpawnedProcess>>>,
    windows_active: Mutex<Option<u64>>,
}

impl SystemPowerBackend {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self::with_platform(runner, current_platform())
    }

    pub fn with_platform(runner: Arc<dyn CommandRunner>, platform: &str) -> Self {
        Self {
            runner,
            platform: platform.to_string(),
            next: AtomicU64::new(0),
            processes: Mutex::new(HashMap::new()),
            windows_active: Mutex::new(None),
        }
    }

    fn start_command(&self, reason: &str) -> Result<u64, String> {
        let token = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let (program, args) = match self.platform.as_str() {
            "darwin" => ("caffeinate", vec!["-d".to_string(), "-i".to_string()]),
            _ => (
                "systemd-inhibit",
                vec![
                    "--what=idle:sleep".to_string(),
                    "--who=Hongguo Drama".to_string(),
                    format!("--why={reason}"),
                    "--mode=block".to_string(),
                    "sleep".to_string(),
                    "infinity".to_string(),
                ],
            ),
        };
        let child = self.runner.spawn(program, &args, &[])?;
        self.processes.lock().unwrap().insert(token, child);
        Ok(token)
    }
}

impl PowerSaveBlockerBackend for SystemPowerBackend {
    fn start(&self, reason: &str) -> Result<u64, String> {
        if self.platform == "win32" {
            let mut active = self.windows_active.lock().unwrap();
            if active.is_some() {
                return Ok(active.unwrap());
            }
            #[cfg(windows)]
            {
                if !platform_state::set_display_awake(true) {
                    return Err("无法开启系统防休眠".to_string());
                }
            }
            let token = self.next.fetch_add(1, Ordering::SeqCst) + 1;
            *active = Some(token);
            return Ok(token);
        }
        self.start_command(reason)
    }

    fn stop(&self, token: u64) -> Result<(), String> {
        if self.platform == "win32" {
            let mut active = self.windows_active.lock().unwrap();
            if active.as_ref() == Some(&token) {
                *active = None;
                #[cfg(windows)]
                {
                    platform_state::set_display_awake(false);
                }
            }
            return Ok(());
        }
        if let Some(child) = self.processes.lock().unwrap().remove(&token) {
            child.stop();
        }
        Ok(())
    }

    fn is_started(&self, token: u64) -> bool {
        if self.platform == "win32" {
            return self.windows_active.lock().unwrap().as_ref() == Some(&token);
        }
        let processes = self.processes.lock().unwrap();
        processes
            .get(&token)
            .map(|child| child.is_running())
            .unwrap_or(false)
    }
}

pub fn current_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    }
}

pub trait PowerBackendFactory: Send + Sync {
    fn backend(&self) -> Arc<dyn PowerSaveBlockerBackend>;
}

/// State machine mirroring `setKeepAwake` in `desktop-ux.js`.
pub struct PowerController {
    backend: Arc<dyn PowerSaveBlockerBackend>,
    state: Mutex<PowerState>,
}

#[derive(Debug, Default)]
struct PowerState {
    token: Option<u64>,
    last_error: String,
}

impl PowerController {
    pub fn new(backend: Arc<dyn PowerSaveBlockerBackend>) -> Self {
        Self {
            backend,
            state: Mutex::new(PowerState::default()),
        }
    }

    pub fn with_memory() -> Self {
        Self::new(Arc::new(MemoryPowerBackend::default()))
    }

    pub fn with_system() -> Self {
        Self::new(Arc::new(SystemPowerBackend::new(Arc::new(
            SystemCommandRunner,
        ))))
    }

    /// Returns `{success, active}` matching the controller IPC results.
    pub fn set_keep_awake(&self, enabled: bool) -> serde_json::Value {
        let mut state = self.state.lock().unwrap();
        if enabled {
            let needs_start = match state.token {
                Some(token) => !self.backend.is_started(token),
                None => true,
            };
            if needs_start {
                match self.backend.start(KEEP_AWAKE_REASON) {
                    Ok(token) => {
                        state.token = Some(token);
                        state.last_error.clear();
                    }
                    Err(error) => {
                        state.last_error = error.clone();
                        return serde_json::json!({"success": false, "active": false, "error": error});
                    }
                }
            }
            serde_json::json!({"success": true, "active": true})
        } else {
            if let Some(token) = state.token.take() {
                if self.backend.is_started(token) {
                    let _ = self.backend.stop(token);
                }
            }
            serde_json::json!({"success": true, "active": false})
        }
    }

    /// Mirrors `PowerState` semantics used by the tray/desktop layer.
    pub fn start(&self, reason: &str) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.token.is_some() {
            return false;
        }
        match self.backend.start(reason) {
            Ok(token) => {
                state.token = Some(token);
                state.last_error.clear();
                true
            }
            Err(error) => {
                state.last_error = error;
                false
            }
        }
    }

    pub fn stop(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(token) = state.token.take() else {
            return false;
        };
        if self.backend.is_started(token) {
            let _ = self.backend.stop(token);
        }
        true
    }

    pub fn is_active(&self) -> bool {
        let state = self.state.lock().unwrap();
        state
            .token
            .map(|token| self.backend.is_started(token))
            .unwrap_or(false)
    }

    pub fn last_error(&self) -> String {
        self.state.lock().unwrap().last_error.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{CommandOutput, SpawnedProcess};
    use std::sync::atomic::AtomicBool;

    struct FakeProcess {
        running: AtomicBool,
    }

    impl SpawnedProcess for FakeProcess {
        fn is_running(&self) -> bool {
            self.running.load(Ordering::SeqCst)
        }

        fn stop(&self) {
            self.running.store(false, Ordering::SeqCst);
        }
    }

    struct FakeRunner {
        calls: Mutex<Vec<(String, Vec<String>)>>,
        fallback: bool,
    }

    impl CommandRunner for FakeRunner {
        fn run(
            &self,
            _program: &str,
            _args: &[String],
            _envs: &[(String, String)],
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            Ok(CommandOutput::default())
        }

        fn run_with_input(
            &self,
            _program: &str,
            _args: &[String],
            _input: &str,
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            Ok(CommandOutput::default())
        }

        fn spawn(
            &self,
            program: &str,
            args: &[String],
            _envs: &[(String, String)],
        ) -> Result<Arc<dyn SpawnedProcess>, String> {
            self.calls
                .lock()
                .unwrap()
                .push((program.to_string(), args.to_vec()));
            if self.fallback {
                return Err("spawn failed".to_string());
            }
            Ok(Arc::new(FakeProcess {
                running: AtomicBool::new(true),
            }))
        }
    }

    #[test]
    fn controller_start_is_idempotent_and_stops_once() {
        let controller = PowerController::with_memory();
        let first = controller.set_keep_awake(true);
        assert_eq!(first["active"], true);
        assert!(controller.is_active());
        let second = controller.start("other");
        assert!(!second, "already active blocker is shared");
        assert_eq!(controller.set_keep_awake(false)["active"], false);
        assert!(!controller.is_active());
        assert_eq!(controller.set_keep_awake(false)["active"], false);
    }

    #[test]
    fn system_backend_spawns_platform_inhibitor_and_cleans_up() {
        let runner = Arc::new(FakeRunner {
            calls: Mutex::new(Vec::new()),
            fallback: false,
        });
        let backend = Arc::new(SystemPowerBackend::with_platform(runner.clone(), "linux"));
        let controller = PowerController::new(backend.clone());
        let result = controller.set_keep_awake(true);
        assert_eq!(result["active"], true);
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls[0].0, "systemd-inhibit");
        assert!(calls[0].1.iter().any(|arg| arg == "--what=idle:sleep"));
        assert!(calls[0]
            .1
            .iter()
            .any(|arg| arg == "--why=prevent-display-sleep"));
        let token = controller.state.lock().unwrap().token.unwrap();
        assert!(backend.is_started(token));
        controller.set_keep_awake(false);
        assert!(!backend.is_started(token));

        let mac_runner = Arc::new(FakeRunner {
            calls: Mutex::new(Vec::new()),
            fallback: false,
        });
        let mac = SystemPowerBackend::with_platform(mac_runner.clone(), "darwin");
        let token = mac.start("prevent-display-sleep").unwrap();
        let calls = mac_runner.calls.lock().unwrap();
        assert_eq!(calls[0].0, "caffeinate");
        assert_eq!(calls[0].1, vec!["-d", "-i"]);
        assert!(mac.is_started(token));
        mac.stop(token).unwrap();
        assert!(!mac.is_started(token));

        let failing_runner = Arc::new(FakeRunner {
            calls: Mutex::new(Vec::new()),
            fallback: true,
        });
        let failing = SystemPowerBackend::with_platform(failing_runner, "linux");
        let controller = PowerController::new(Arc::new(failing));
        let result = controller.set_keep_awake(true);
        assert_eq!(result["success"], false);
        assert_eq!(result["active"], false);
        assert!(controller.last_error().contains("spawn failed"));
    }
}
