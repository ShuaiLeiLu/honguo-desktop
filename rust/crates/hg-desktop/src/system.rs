//! Injectable command runner used by desktop backends (tray notifications,
//! power-save blockers, shell integrations, update installers and tests).

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    pub fn success(&self) -> bool {
        self.status == 0
    }
}

pub trait SpawnedProcess: Send + Sync {
    fn is_running(&self) -> bool;
    fn stop(&self);
}

pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        program: &str,
        args: &[String],
        envs: &[(String, String)],
        timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, String>;

    fn run_with_input(
        &self,
        program: &str,
        args: &[String],
        input: &str,
        timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, String>;

    fn spawn(
        &self,
        program: &str,
        args: &[String],
        envs: &[(String, String)],
    ) -> Result<Arc<dyn SpawnedProcess>, String>;
}

struct SystemChild {
    child: Mutex<std::process::Child>,
}

impl SpawnedProcess for SystemChild {
    fn is_running(&self) -> bool {
        let mut child = self.child.lock().unwrap();
        matches!(child.try_wait(), Ok(None))
    }

    fn stop(&self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub struct SystemCommandRunner;

fn build_command(program: &str, args: &[String], envs: &[(String, String)]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    command
}

fn read_pipe<R: Read + Send + 'static>(mut reader: R) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = reader.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).to_string()
    })
}

fn finish_child(
    mut child: std::process::Child,
    stdout_reader: std::thread::JoinHandle<String>,
    stderr_reader: std::thread::JoinHandle<String>,
    program: &str,
    timeout_ms: Option<u64>,
) -> Result<CommandOutput, String> {
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if let Some(timeout) = timeout_ms {
                    if started.elapsed() >= Duration::from_millis(timeout) {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!("命令执行超时: {program}"));
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                let _ = child.kill();
                return Err(error.to_string());
            }
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(CommandOutput {
        status: status.code().unwrap_or(-1),
        stdout,
        stderr,
    })
}

impl CommandRunner for SystemCommandRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        envs: &[(String, String)],
        timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, String> {
        let mut command = build_command(program, args, envs);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("{program}: {error}"))?;
        let stdout_reader = child
            .stdout
            .take()
            .map(read_pipe)
            .unwrap_or_else(|| std::thread::spawn(|| String::new()));
        let stderr_reader = child
            .stderr
            .take()
            .map(read_pipe)
            .unwrap_or_else(|| std::thread::spawn(|| String::new()));
        finish_child(child, stdout_reader, stderr_reader, program, timeout_ms)
    }

    fn run_with_input(
        &self,
        program: &str,
        args: &[String],
        input: &str,
        timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, String> {
        let mut command = build_command(program, args, &[]);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("{program}: {error}"))?;
        let input_owned = input.to_string();
        let mut stdin = child.stdin.take();
        std::thread::spawn(move || {
            if let Some(mut stdin) = stdin.take() {
                let _ = stdin.write_all(input_owned.as_bytes());
                let _ = stdin.flush();
            }
        });
        let stdout_reader = child
            .stdout
            .take()
            .map(read_pipe)
            .unwrap_or_else(|| std::thread::spawn(|| String::new()));
        let stderr_reader = child
            .stderr
            .take()
            .map(read_pipe)
            .unwrap_or_else(|| std::thread::spawn(|| String::new()));
        finish_child(child, stdout_reader, stderr_reader, program, timeout_ms)
    }

    fn spawn(
        &self,
        program: &str,
        args: &[String],
        envs: &[(String, String)],
    ) -> Result<Arc<dyn SpawnedProcess>, String> {
        let mut command = build_command(program, args, envs);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command
            .spawn()
            .map_err(|error| format!("{program}: {error}"))?;
        Ok(Arc::new(SystemChild {
            child: Mutex::new(child),
        }))
    }
}

/// Resolve an executable on `PATH` without invoking a shell.
pub fn find_on_path(program: &str) -> Option<String> {
    if program.contains('/') || program.contains('\\') {
        let path = std::path::Path::new(program);
        if path.is_file() {
            return Some(program.to_string());
        }
        return None;
    }
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate.display().to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_runner_captures_stdout_stderr_and_input() {
        let runner = SystemCommandRunner;
        let out = runner
            .run(
                "/bin/sh",
                &["-c".into(), "printf hello".into()],
                &[],
                Some(3000),
            )
            .unwrap();
        assert_eq!(out.status, 0);
        assert_eq!(out.stdout, "hello");

        let out = runner
            .run_with_input("cat", &[], "piped-data", Some(3000))
            .unwrap();
        assert_eq!(out.stdout, "piped-data");

        let failed = runner
            .run(
                "/bin/sh",
                &["-c".into(), "echo oops >&2; exit 7".into()],
                &[],
                Some(3000),
            )
            .unwrap();
        assert_eq!(failed.status, 7);
        assert!(failed.stderr.contains("oops"));
    }

    #[test]
    fn system_runner_reports_timeout_and_spawns_process() {
        let runner = SystemCommandRunner;
        let err = runner
            .run("/bin/sh", &["-c".into(), "sleep 5".into()], &[], Some(30))
            .unwrap_err();
        assert!(err.contains("超时"));
        let child = runner
            .spawn("/bin/sh", &["-c".into(), "sleep 5".into()], &[])
            .unwrap();
        assert!(child.is_running());
        child.stop();
        assert!(!child.is_running());
    }
}
