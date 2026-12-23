//! Unsigned macOS app self-replace updater compatible with
//! `src/native/mac-unsigned-updater.js`.

use super::{sha512_base64_file, MacInstallOutcome, MacSelfReplace, MacUpdateError};
use crate::system::{CommandOutput, CommandRunner, SpawnedProcess};
use regex::Regex;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

fn bundle_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(.+\.app)/Contents/MacOS/[^/]+$").unwrap())
}

fn team_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^TeamIdentifier=(.+)$").unwrap())
}

fn strip_zero_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d+\.\d+)\.0$").unwrap())
}

fn normalize_posix_path(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let absolute = if input.starts_with('/') {
        input.to_string()
    } else if let Ok(cwd) = std::env::current_dir() {
        format!("{}/{}", cwd.to_string_lossy().trim_end_matches('/'), input)
    } else {
        input.to_string()
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in absolute.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

fn resolve_path_lexical(path: &Path) -> PathBuf {
    let mut absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    if normalized.as_os_str().is_empty() {
        absolute = PathBuf::from("/");
        return absolute;
    }
    normalized
}

pub fn resolve_app_bundle_path(exec_path: &str) -> String {
    let normalized = normalize_posix_path(exec_path);
    let Some(captures) = bundle_regex().captures(&normalized) else {
        return String::new();
    };
    let app_path = captures.get(1).map(|m| m.as_str()).unwrap_or("");
    if app_path.is_empty()
        || app_path.starts_with("/Volumes/")
        || app_path.contains("/AppTranslocation/")
    {
        return String::new();
    }
    app_path.to_string()
}

pub fn has_valid_team_signature(codesign_output: &str) -> bool {
    let text = codesign_output;
    if text.is_empty() || text.to_lowercase().contains("signature=adhoc") {
        return false;
    }
    let Some(captures) = team_regex().captures(text) else {
        return false;
    };
    let team = captures.get(1).map(|m| m.as_str().trim()).unwrap_or("");
    !team.is_empty() && team.to_lowercase() != "not set"
}

pub fn normalize_version(value: &str) -> String {
    let trimmed = value.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    strip_zero_regex().replace(stripped, "$1").to_string()
}

pub fn resolve_bundle_executable(
    staged_app: &Path,
    executable: &str,
) -> Result<PathBuf, MacUpdateError> {
    let macos_dir = resolve_path_lexical(&staged_app.join("Contents").join("MacOS"));
    let invalid = || MacUpdateError::new("更新包可执行文件路径无效，已取消安装。");
    if executable.is_empty()
        || executable.contains('\0')
        || executable.contains('/')
        || executable.contains('\\')
    {
        return Err(invalid());
    }
    let candidate = resolve_path_lexical(&macos_dir.join(executable));
    if candidate.parent() != Some(macos_dir.as_path())
        || candidate
            .file_name()
            .map(|name| name.to_string_lossy() != executable)
            .unwrap_or(true)
    {
        return Err(invalid());
    }
    Ok(candidate)
}

pub fn assert_bundle_path(
    staged_app: &Path,
    target: &Path,
    message: &str,
) -> Result<PathBuf, MacUpdateError> {
    let root = resolve_path_lexical(staged_app);
    let resolved = resolve_path_lexical(target);
    let Ok(relative) = resolved.strip_prefix(&root) else {
        return Err(MacUpdateError::new(message));
    };
    if relative.as_os_str().is_empty() {
        return Err(MacUpdateError::new(message));
    }
    let components: Vec<_> = relative.components().collect();
    let mut current = root.clone();
    for (index, component) in components.iter().enumerate() {
        let Component::Normal(part) = component else {
            return Err(MacUpdateError::new(message));
        };
        current.push(part);
        let Ok(metadata) = fs::symlink_metadata(&current) else {
            return Err(MacUpdateError::new(message));
        };
        let last = index + 1 == components.len();
        if metadata.file_type().is_symlink()
            || (if last {
                !metadata.file_type().is_file()
            } else {
                !metadata.file_type().is_dir()
            })
        {
            return Err(MacUpdateError::new(message));
        }
    }
    Ok(resolved)
}

pub fn find_single_staged_app(staging_dir: &Path) -> Result<PathBuf, MacUpdateError> {
    let invalid = || MacUpdateError::new("更新包结构异常，未找到唯一的应用目录。");
    let Ok(entries) = fs::read_dir(staging_dir) else {
        return Err(invalid());
    };
    let mut apps: Vec<(String, fs::FileType)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".app") && !name.starts_with("._") {
            let Ok(file_type) = entry.file_type() else {
                return Err(invalid());
            };
            apps.push((name, file_type));
        }
    }
    if apps.len() != 1 {
        return Err(invalid());
    }
    let (name, file_type) = &apps[0];
    if file_type.is_symlink() || !file_type.is_dir() {
        return Err(invalid());
    }
    Ok(staging_dir.join(name))
}

pub fn build_replace_script() -> String {
    [
        "#!/bin/sh",
        "set -u",
        "OLD_PID=\"$1\"",
        "TARGET_APP=\"$2\"",
        "STAGED_APP=\"$3\"",
        "BACKUP_APP=\"$4\"",
        "STAGING_DIR=\"$5\"",
        "RELAUNCH=\"$6\"",
        "i=0",
        "while [ \"$i\" -lt 150 ]; do",
        "  if ! kill -0 \"$OLD_PID\" 2>/dev/null; then",
        "    break",
        "  fi",
        "  sleep 0.2",
        "  i=$((i + 1))",
        "done",
        "if kill -0 \"$OLD_PID\" 2>/dev/null; then",
        "  rm -rf \"$STAGING_DIR\"",
        "  exit 1",
        "fi",
        "if ! mv \"$TARGET_APP\" \"$BACKUP_APP\"; then",
        "  rm -rf \"$STAGING_DIR\"",
        "  exit 1",
        "fi",
        "if ! mv \"$STAGED_APP\" \"$TARGET_APP\"; then",
        "  mv \"$BACKUP_APP\" \"$TARGET_APP\" 2>/dev/null || true",
        "  rm -rf \"$STAGING_DIR\"",
        "  exit 1",
        "fi",
        "/usr/bin/xattr -cr \"$TARGET_APP\" 2>/dev/null || true",
        "rm -rf \"$STAGING_DIR\"",
        "if [ \"$RELAUNCH\" = \"1\" ]; then",
        "  /usr/bin/open -n \"$TARGET_APP\" || /usr/bin/open \"$TARGET_APP\"",
        "fi",
        "",
    ]
    .join("\n")
}

#[cfg(unix)]
fn path_is_writable_dir(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(bytes) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(bytes.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(not(unix))]
fn path_is_writable_dir(path: &Path) -> bool {
    fs::metadata(path)
        .map(|metadata| metadata.is_dir() && !metadata.permissions().readonly())
        .unwrap_or(false)
}

pub struct MacUnsignedUpdater {
    exec_path: String,
    pid: u32,
    platform: String,
    arch: String,
    quit_app: Box<dyn Fn() + Send + Sync>,
    runner: Arc<dyn CommandRunner>,
    relaunch: bool,
    verify_arch: bool,
    cached_unsigned: Mutex<Option<bool>>,
}

impl MacUnsignedUpdater {
    pub fn new(
        exec_path: impl Into<String>,
        pid: u32,
        platform: impl Into<String>,
        arch: impl Into<String>,
        quit_app: Box<dyn Fn() + Send + Sync>,
        runner: Arc<dyn CommandRunner>,
    ) -> Self {
        Self {
            exec_path: exec_path.into(),
            pid,
            platform: platform.into(),
            arch: arch.into(),
            quit_app,
            runner,
            relaunch: true,
            verify_arch: true,
            cached_unsigned: Mutex::new(None),
        }
    }

    pub fn with_flags(mut self, relaunch: bool, verify_arch: bool) -> Self {
        self.relaunch = relaunch;
        self.verify_arch = verify_arch;
        self
    }

    pub fn get_app_path(&self) -> String {
        if self.platform != "darwin" {
            return String::new();
        }
        resolve_app_bundle_path(&self.exec_path)
    }

    fn is_developer_id_signed(&self, app_path: &str) -> bool {
        let args = vec!["-dv".to_string(), app_path.to_string()];
        match self
            .runner
            .run("/usr/bin/codesign", &args, &[], Some(10_000))
        {
            Ok(output) if output.status == 0 => {
                has_valid_team_signature(&format!("{}\n{}", output.stdout, output.stderr))
            }
            _ => false,
        }
    }

    pub fn should_use(&self) -> bool {
        if self.platform != "darwin" {
            return false;
        }
        let app_path = self.get_app_path();
        if app_path.is_empty() || !Path::new(&app_path).exists() {
            return false;
        }
        let mut cached = self.cached_unsigned.lock().unwrap();
        if cached.is_none() {
            *cached = Some(!self.is_developer_id_signed(&app_path));
        }
        cached.unwrap_or(false)
    }

    fn read_plist_value(&self, plist_path: &Path, key: &str) -> Result<String, MacUpdateError> {
        let args = vec![
            "-c".to_string(),
            format!("Print :{key}"),
            plist_path.to_string_lossy().to_string(),
        ];
        match self
            .runner
            .run("/usr/libexec/PlistBuddy", &args, &[], Some(10_000))
        {
            Ok(output) if output.status == 0 => Ok(output.stdout.trim().to_string()),
            _ => Err(MacUpdateError::new(
                "无法读取应用清单信息，请前往发布页手动下载安装。",
            )),
        }
    }

    pub fn install_update(
        &self,
        zip_path: &str,
        expected_version: &str,
        expected_sha512: Option<&str>,
        can_proceed: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<MacInstallOutcome, MacUpdateError> {
        let target_app = self.get_app_path();
        if target_app.is_empty() || !Path::new(&target_app).exists() {
            return Err(MacUpdateError::new(
                "请先将应用放入“应用程序”文件夹后重新打开，再使用应用内更新。",
            ));
        }
        if zip_path.is_empty() {
            return Err(MacUpdateError::new(
                "未找到已校验的更新包，请重新下载更新。",
            ));
        }
        let zip = Path::new(zip_path);
        let Ok(metadata) = fs::symlink_metadata(zip) else {
            return Err(MacUpdateError::new(
                "未找到已校验的更新包，请重新下载更新。",
            ));
        };
        if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
            return Err(MacUpdateError::new(
                "未找到已校验的更新包，请重新下载更新。",
            ));
        }
        let target_app_path = PathBuf::from(&target_app);
        let parent_dir = target_app_path
            .parent()
            .ok_or_else(|| {
                MacUpdateError::new("请先将应用放入“应用程序”文件夹后重新打开，再使用应用内更新。")
            })?
            .to_path_buf();
        if !path_is_writable_dir(&parent_dir) {
            return Err(MacUpdateError::new(
                "当前安装目录没有写入权限，请前往发布页手动下载安装。",
            ));
        }
        if let Some(expected) = expected_sha512.filter(|value| !value.is_empty()) {
            let actual = sha512_base64_file(zip)
                .map_err(|_| MacUpdateError::new("更新包校验失败，请重新下载更新。"))?;
            if actual != expected.trim() {
                return Err(MacUpdateError::new("更新包校验失败，请重新下载更新。"));
            }
        }
        let current_plist = target_app_path.join("Contents").join("Info.plist");
        let current_bundle_id = match self.read_plist_value(&current_plist, "CFBundleIdentifier") {
            Ok(value) if !value.is_empty() => value,
            _ => {
                return Err(MacUpdateError::new(
                    "无法读取当前应用标识，请前往发布页手动下载安装。",
                ))
            }
        };
        let staging_dir = create_staging_dir(&parent_dir, self.pid)?;
        let result = self.install_in_staging(
            &staging_dir,
            zip,
            &target_app_path,
            &current_bundle_id,
            expected_version,
            can_proceed,
        );
        match result {
            Ok(outcome) => {
                if !outcome.handed_off {
                    let _ = fs::remove_dir_all(&staging_dir);
                }
                Ok(outcome)
            }
            Err(error) => {
                let _ = fs::remove_dir_all(&staging_dir);
                Err(error)
            }
        }
    }

    fn install_in_staging(
        &self,
        staging_dir: &Path,
        zip: &Path,
        target_app: &Path,
        current_bundle_id: &str,
        expected_version: &str,
        can_proceed: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<MacInstallOutcome, MacUpdateError> {
        let ditto_args = vec![
            "-x".to_string(),
            "-k".to_string(),
            zip.to_string_lossy().to_string(),
            staging_dir.to_string_lossy().to_string(),
        ];
        match self
            .runner
            .run("/usr/bin/ditto", &ditto_args, &[], Some(180_000))
        {
            Ok(output) if output.status == 0 => {}
            _ => {
                return Err(MacUpdateError::new("更新包解压失败，已取消安装。"));
            }
        }
        let staged_app = find_single_staged_app(staging_dir)?;
        let staged_plist = assert_bundle_path(
            &staged_app,
            &staged_app.join("Contents").join("Info.plist"),
            "更新包清单文件无效，已取消安装。",
        )?;
        let staged_bundle_id = self
            .read_plist_value(&staged_plist, "CFBundleIdentifier")
            .map_err(|_| MacUpdateError::new("更新包清单文件无效，已取消安装。"))?;
        if staged_bundle_id != current_bundle_id {
            return Err(MacUpdateError::new(
                "更新包应用标识与当前程序不一致，已取消安装。",
            ));
        }
        let staged_version = self
            .read_plist_value(&staged_plist, "CFBundleShortVersionString")
            .map_err(|_| MacUpdateError::new("更新包清单文件无效，已取消安装。"))?;
        if !expected_version.is_empty()
            && normalize_version(&staged_version) != normalize_version(expected_version)
        {
            return Err(MacUpdateError::new(
                "更新包版本与预期不一致，请重新检查更新。",
            ));
        }
        let executable = self
            .read_plist_value(&staged_plist, "CFBundleExecutable")
            .map_err(|_| MacUpdateError::new("更新包清单文件无效，已取消安装。"))?;
        let executable_path = resolve_bundle_executable(&staged_app, &executable)?;
        let executable_path = assert_bundle_path(
            &staged_app,
            &executable_path,
            "更新包缺少可执行文件，已取消安装。",
        )?;
        if self.verify_arch {
            let lipo_args = vec![
                "-archs".to_string(),
                executable_path.to_string_lossy().to_string(),
            ];
            let archs = match self
                .runner
                .run("/usr/bin/lipo", &lipo_args, &[], Some(10_000))
            {
                Ok(output) if output.status == 0 => output.stdout,
                _ => {
                    return Err(MacUpdateError::new("无法校验更新包架构，已取消安装。"));
                }
            };
            let arch_list: Vec<&str> = archs.split_whitespace().collect();
            let compatible = if self.arch == "arm64" {
                arch_list.contains(&"arm64") || arch_list.contains(&"x86_64")
            } else {
                arch_list.contains(&"x86_64")
            };
            if !compatible {
                return Err(MacUpdateError::new(
                    "更新包架构与当前 Mac 不匹配，已取消安装。",
                ));
            }
        }
        let xattr_args = vec!["-cr".to_string(), staged_app.to_string_lossy().to_string()];
        let _ = self
            .runner
            .run("/usr/bin/xattr", &xattr_args, &[], Some(30_000));
        if !can_proceed() {
            return Ok(MacInstallOutcome { handed_off: false });
        }
        let backup_app = staging_dir.join("backup.app");
        let script_path = staging_dir.join("apply-update.sh");
        let script = build_replace_script();
        fs::write(&script_path, script).map_err(|_| {
            MacUpdateError::new("无法准备更新替换脚本，请重试或前往发布页下载安装。")
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700));
        }
        let args = vec![
            script_path.to_string_lossy().to_string(),
            self.pid.to_string(),
            target_app.to_string_lossy().to_string(),
            staged_app.to_string_lossy().to_string(),
            backup_app.to_string_lossy().to_string(),
            staging_dir.to_string_lossy().to_string(),
            if self.relaunch { "1" } else { "0" }.to_string(),
        ];
        self.runner.spawn("/bin/sh", &args, &[]).map_err(|_| {
            MacUpdateError::new("无法启动更新替换程序，请重试或前往发布页下载安装。")
        })?;
        (self.quit_app)();
        Ok(MacInstallOutcome { handed_off: true })
    }
}

impl MacSelfReplace for MacUnsignedUpdater {
    fn should_use(&self) -> bool {
        MacUnsignedUpdater::should_use(self)
    }

    fn install(
        &self,
        zip_path: &str,
        expected_version: &str,
        can_proceed: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<MacInstallOutcome, MacUpdateError> {
        self.install_update(zip_path, expected_version, None, can_proceed)
    }
}

fn create_staging_dir(parent: &Path, pid: u32) -> Result<PathBuf, MacUpdateError> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    for _ in 0..100 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let sequence = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let path = parent.join(format!(".hongguo-update-{pid}-{nanos}-{sequence}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                return Err(MacUpdateError::new(
                    "无法创建更新临时目录，请检查磁盘空间后重试。",
                ))
            }
        }
    }
    Err(MacUpdateError::new(
        "无法创建更新临时目录，请检查磁盘空间后重试。",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::CommandRunner;
    use std::collections::HashMap;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DummyProcess;

    impl SpawnedProcess for DummyProcess {
        fn is_running(&self) -> bool {
            false
        }

        fn stop(&self) {}
    }

    #[derive(Clone)]
    struct Scenario {
        codesign_output: String,
        current_plist: String,
        current_bundle_id: String,
        staged_bundle_id: String,
        staged_version: String,
        executable: String,
        archs: String,
        staged_app_name: String,
        create_mode: String,
        lipo_error: bool,
    }

    impl Default for Scenario {
        fn default() -> Self {
            Self {
                codesign_output: "Signature=adhoc\nTeamIdentifier=not set\n".to_string(),
                current_plist: String::new(),
                current_bundle_id: "io.github.jackotom.hongguo-drama-mac".to_string(),
                staged_bundle_id: "io.github.jackotom.hongguo-drama-mac".to_string(),
                staged_version: "8.8.0".to_string(),
                executable: "红果短剧".to_string(),
                archs: "arm64 x86_64".to_string(),
                staged_app_name: "红果短剧.app".to_string(),
                create_mode: "normal".to_string(),
                lipo_error: false,
            }
        }
    }

    struct FakeRunner {
        scenario: Mutex<Scenario>,
        spawns: Mutex<Vec<(String, Vec<String>, Vec<(String, String)>)>>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeRunner {
        fn new(scenario: Scenario) -> Arc<Self> {
            Arc::new(Self {
                scenario: Mutex::new(scenario),
                spawns: Mutex::new(Vec::new()),
                calls: Mutex::new(Vec::new()),
            })
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(
            &self,
            program: &str,
            args: &[String],
            _envs: &[(String, String)],
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("{program} {}", args.join(" ")));
            let scenario = self.scenario.lock().unwrap().clone();
            match program {
                "/usr/bin/codesign" => Ok(CommandOutput {
                    status: 0,
                    stdout: String::new(),
                    stderr: scenario.codesign_output,
                }),
                "/usr/libexec/PlistBuddy" => {
                    let key = args
                        .get(1)
                        .and_then(|value| value.strip_prefix("Print :"))
                        .unwrap_or("");
                    let plist = args.get(2).cloned().unwrap_or_default();
                    let current = !scenario.current_plist.is_empty()
                        && Path::new(&plist) == Path::new(&scenario.current_plist);
                    let value = if current {
                        match key {
                            "CFBundleIdentifier" => scenario.current_bundle_id,
                            "CFBundleShortVersionString" => "8.7.0".to_string(),
                            "CFBundleExecutable" => scenario.executable.clone(),
                            _ => String::new(),
                        }
                    } else {
                        match key {
                            "CFBundleIdentifier" => scenario.staged_bundle_id.clone(),
                            "CFBundleShortVersionString" => scenario.staged_version.clone(),
                            "CFBundleExecutable" => scenario.executable.clone(),
                            _ => String::new(),
                        }
                    };
                    Ok(CommandOutput {
                        status: 0,
                        stdout: format!("{value}\n"),
                        stderr: String::new(),
                    })
                }
                "/usr/bin/ditto" => {
                    let staging = args.last().cloned().unwrap_or_default();
                    let staging = PathBuf::from(staging);
                    let app = staging.join(&scenario.staged_app_name);
                    fs::create_dir_all(app.join("Contents").join("MacOS")).unwrap();
                    fs::create_dir_all(app.join("Contents").join("Resources")).unwrap();
                    let macos = app.join("Contents").join("MacOS");
                    let exec = macos.join(&scenario.executable);
                    fs::write(&exec, b"binary").unwrap();
                    fs::write(app.join("Contents").join("Info.plist"), b"plist").unwrap();
                    match scenario.create_mode.as_str() {
                        "symlink_exec" => {
                            let _ = fs::remove_file(&exec);
                            std::os::unix::fs::symlink("/bin/echo", &exec).unwrap();
                        }
                        "symlink_dir" => {
                            let real = app.join("Contents").join("RealMacOS");
                            fs::rename(&macos, &real).unwrap();
                            std::os::unix::fs::symlink(&real, &macos).unwrap();
                        }
                        "symlink_plist" => {
                            let plist = app.join("Contents").join("Info.plist");
                            let outside = staging.join("outside.plist");
                            fs::write(&outside, b"plist").unwrap();
                            let _ = fs::remove_file(&plist);
                            std::os::unix::fs::symlink(&outside, &plist).unwrap();
                        }
                        "two_apps" => {
                            fs::create_dir_all(staging.join("Other.app")).unwrap();
                        }
                        "no_app" => {
                            let _ = fs::remove_dir_all(&app);
                        }
                        _ => {}
                    }
                    Ok(CommandOutput {
                        status: 0,
                        stdout: String::new(),
                        stderr: String::new(),
                    })
                }
                "/usr/bin/lipo" => {
                    if scenario.lipo_error {
                        return Err("lipo failed".to_string());
                    }
                    Ok(CommandOutput {
                        status: 0,
                        stdout: format!("{}\n", scenario.archs),
                        stderr: String::new(),
                    })
                }
                "/usr/bin/xattr" => Ok(CommandOutput {
                    status: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                }),
                _ => Err(format!("unexpected command {program}")),
            }
        }

        fn run_with_input(
            &self,
            _program: &str,
            _args: &[String],
            _input: &str,
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, String> {
            Err("not used".to_string())
        }

        fn spawn(
            &self,
            program: &str,
            args: &[String],
            envs: &[(String, String)],
        ) -> Result<Arc<dyn SpawnedProcess>, String> {
            self.calls.lock().unwrap().push(format!("spawn {program}"));
            self.spawns
                .lock()
                .unwrap()
                .push((program.to_string(), args.to_vec(), envs.to_vec()));
            Ok(Arc::new(DummyProcess))
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "hg-desktop-mac-updater-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn prepare_target(root: &Path) -> (PathBuf, PathBuf) {
        let parent = root.join("Apps With Space");
        let app = parent.join("红果短剧.app");
        let macos = app.join("Contents").join("MacOS");
        fs::create_dir_all(&macos).unwrap();
        let exec = macos.join("红果短剧");
        fs::write(&exec, b"old").unwrap();
        let plist = app.join("Contents").join("Info.plist");
        fs::write(&plist, b"old-plist").unwrap();
        (exec, plist)
    }

    #[test]
    fn pure_mac_helpers_match_oracle() {
        assert_eq!(
            resolve_app_bundle_path("/Applications/红果短剧.app/Contents/MacOS/红果短剧"),
            "/Applications/红果短剧.app"
        );
        assert_eq!(
            resolve_app_bundle_path("/Users/demo/My Apps/Hongguo.app/Contents/MacOS/红果短剧"),
            "/Users/demo/My Apps/Hongguo.app"
        );
        assert_eq!(
            resolve_app_bundle_path("/Volumes/红果短剧/红果短剧.app/Contents/MacOS/红果短剧"),
            ""
        );
        assert_eq!(
            resolve_app_bundle_path(
                "/private/var/folders/xx/AppTranslocation/ABC/d/红果短剧.app/Contents/MacOS/红果短剧"
            ),
            ""
        );
        assert_eq!(resolve_app_bundle_path("/usr/local/bin/node"), "");
        assert!(!has_valid_team_signature(
            "Signature=adhoc\nTeamIdentifier=not set\n"
        ));
        assert!(!has_valid_team_signature("TeamIdentifier=not set\n"));
        assert!(!has_valid_team_signature(""));
        assert!(has_valid_team_signature(
            "Authority=Developer ID Application: Example\nTeamIdentifier=ABCD123456\n"
        ));
        assert_eq!(normalize_version("v8.8.0"), "8.8");
        assert_eq!(normalize_version("8.8.0"), "8.8");
        assert_eq!(normalize_version("8.8"), "8.8");
        let app = Path::new("/tmp/Hongguo.app");
        assert_eq!(
            resolve_bundle_executable(app, "红果短剧").unwrap(),
            PathBuf::from("/tmp/Hongguo.app/Contents/MacOS/红果短剧")
        );
        for value in ["", "../escape", "sub/binary", "/tmp/binary", "bad\0name"] {
            assert!(resolve_bundle_executable(app, value)
                .unwrap_err()
                .user_message
                .contains("可执行文件路径无效"));
        }
        let script = build_replace_script();
        assert!(script.contains("mv \"$TARGET_APP\" \"$BACKUP_APP\""));
        assert!(script.contains("mv \"$BACKUP_APP\" \"$TARGET_APP\""));
        assert!(script.contains("/usr/bin/xattr -cr \"$TARGET_APP\""));
        assert!(script.ends_with("fi\n"));
    }

    #[test]
    fn should_use_checks_codesign_team_signature() {
        let root = temp_root("sig");
        let (exec, _plist) = prepare_target(&root);
        let runner = FakeRunner::new(Scenario::default());
        let updater = MacUnsignedUpdater::new(
            exec.to_string_lossy().to_string(),
            1,
            "darwin",
            "arm64",
            Box::new(|| {}),
            runner.clone(),
        );
        assert!(updater.should_use());
        {
            let mut scenario = runner.scenario.lock().unwrap();
            scenario.codesign_output =
                "Authority=Developer ID\nTeamIdentifier=TEAM123456\n".to_string();
        }
        let signed = MacUnsignedUpdater::new(
            exec.to_string_lossy().to_string(),
            1,
            "darwin",
            "arm64",
            Box::new(|| {}),
            runner.clone(),
        );
        assert!(!signed.should_use());
        let wrong_platform = MacUnsignedUpdater::new(
            exec.to_string_lossy().to_string(),
            1,
            "linux",
            "arm64",
            Box::new(|| {}),
            runner.clone(),
        );
        assert!(!wrong_platform.should_use());
        let _ = fs::remove_dir_all(root);
    }

    fn run_install_scenario(
        name: &str,
        scenario_updates: impl FnOnce(&mut Scenario),
        arch: &str,
        version: &str,
        sha: Option<&str>,
        can_proceed: bool,
    ) -> (
        Result<MacInstallOutcome, MacUpdateError>,
        Arc<FakeRunner>,
        PathBuf,
        PathBuf,
        Arc<AtomicUsize>,
    ) {
        let root = temp_root(name);
        let (exec, plist) = prepare_target(&root);
        let zip = root.join("update.zip");
        fs::write(&zip, b"zip-content").unwrap();
        let mut scenario = Scenario::default();
        scenario.current_plist = plist.to_string_lossy().to_string();
        scenario_updates(&mut scenario);
        let runner = FakeRunner::new(scenario);
        let quits = Arc::new(AtomicUsize::new(0));
        let quits_clone = quits.clone();
        let updater = MacUnsignedUpdater::new(
            exec.to_string_lossy().to_string(),
            4321,
            "darwin",
            arch,
            Box::new(move || {
                quits_clone.fetch_add(1, Ordering::SeqCst);
            }),
            runner.clone(),
        )
        .with_flags(false, true);
        let proceed = can_proceed;
        let result =
            updater.install_update(zip.to_string_lossy().as_ref(), version, sha, &move || {
                proceed
            });
        (result, runner, root, plist, quits)
    }

    #[test]
    fn install_hands_off_replace_script_and_checks_sha512() {
        let actual_sha = {
            let root = temp_root("sha");
            let zip = root.join("update.zip");
            fs::write(&zip, b"zip-content").unwrap();
            let digest = sha512_base64_file(&zip).unwrap();
            let _ = fs::remove_dir_all(root);
            digest
        };
        let (result, runner, root, plist, quits) =
            run_install_scenario("handoff", |_| {}, "arm64", "8.8", Some(&actual_sha), true);
        assert_eq!(result.unwrap(), MacInstallOutcome { handed_off: true });
        assert_eq!(quits.load(Ordering::SeqCst), 1);
        let spawns = runner.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 1);
        let (program, args, _) = &spawns[0];
        assert_eq!(program, "/bin/sh");
        assert_eq!(args.len(), 7);
        let script_path = PathBuf::from(&args[0]);
        assert!(script_path.exists());
        assert_eq!(
            fs::read_to_string(&script_path).unwrap(),
            build_replace_script()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&script_path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        assert_eq!(args[1], "4321");
        assert_eq!(
            args[2],
            plist.parent().unwrap().parent().unwrap().to_string_lossy()
        );
        assert!(args[3].ends_with("红果短剧.app"));
        assert!(args[4].ends_with("backup.app"));
        assert_eq!(args[6], "0");
        let staging = PathBuf::from(&args[5]);
        assert!(staging.exists());
        // cleanup staging and root
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_dir_all(root);

        let (mismatch, runner, root, _plist, quits) = run_install_scenario(
            "sha-mismatch",
            |_| {},
            "arm64",
            "8.8",
            Some("wrong-digest"),
            true,
        );
        let error = mismatch.unwrap_err();
        assert!(error.user_message.contains("更新包校验失败"));
        assert_eq!(quits.load(Ordering::SeqCst), 0);
        assert!(runner.spawns.lock().unwrap().is_empty());
        assert!(!root
            .join("Apps With Space")
            .read_dir()
            .unwrap()
            .any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".hongguo-update-")
            }));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn install_validates_bundle_id_version_arch_symlinks_and_cancellation() {
        let (result, runner, root, _plist, quits) = run_install_scenario(
            "bundle-id",
            |scenario| scenario.staged_bundle_id = "com.evil.other".to_string(),
            "arm64",
            "8.8",
            None,
            true,
        );
        assert!(result.unwrap_err().user_message.contains("应用标识"));
        assert_eq!(quits.load(Ordering::SeqCst), 0);
        let parent = root.join("Apps With Space");
        assert!(!parent.read_dir().unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".hongguo-update-")));
        let _ = fs::remove_dir_all(root);

        let (result, runner, root, _plist, quits) = run_install_scenario(
            "version",
            |scenario| scenario.staged_version = "8.9.0".to_string(),
            "arm64",
            "8.8",
            None,
            true,
        );
        assert!(result
            .unwrap_err()
            .user_message
            .contains("版本与预期不一致"));
        assert_eq!(quits.load(Ordering::SeqCst), 0);
        assert!(runner.spawns.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(root);

        let (result, runner, root, _plist, quits) = run_install_scenario(
            "arch",
            |scenario| scenario.archs = "ppc".to_string(),
            "arm64",
            "8.8",
            None,
            true,
        );
        assert!(result.unwrap_err().user_message.contains("架构"));
        assert_eq!(quits.load(Ordering::SeqCst), 0);
        assert!(runner.spawns.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(root);

        for (mode, needle) in [
            ("symlink_exec", "可执行文件"),
            ("symlink_dir", "可执行文件"),
            ("symlink_plist", "清单文件"),
            ("two_apps", "结构异常"),
            ("no_app", "结构异常"),
        ] {
            let (result, runner, root, _plist, quits) = run_install_scenario(
                mode,
                |scenario| scenario.create_mode = mode.to_string(),
                "arm64",
                "8.8",
                None,
                true,
            );
            let error = result.unwrap_err();
            assert!(
                error.user_message.contains(needle),
                "{mode}: {}",
                error.user_message
            );
            assert_eq!(quits.load(Ordering::SeqCst), 0);
            assert!(runner.spawns.lock().unwrap().is_empty());
            let parent = root.join("Apps With Space");
            assert!(!parent.read_dir().unwrap().any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".hongguo-update-")));
            let _ = fs::remove_dir_all(root);
        }

        let (result, runner, root, _plist, quits) =
            run_install_scenario("cancel", |_| {}, "arm64", "8.8", None, false);
        assert_eq!(result.unwrap(), MacInstallOutcome { handed_off: false });
        assert_eq!(quits.load(Ordering::SeqCst), 0);
        assert!(runner.spawns.lock().unwrap().is_empty());
        let parent = root.join("Apps With Space");
        assert!(!parent.read_dir().unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".hongguo-update-")));
        let old_marker = fs::read_to_string(
            parent
                .join("红果短剧.app")
                .join("Contents")
                .join("Info.plist"),
        )
        .unwrap();
        assert_eq!(old_marker, "old-plist");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn replace_script_swaps_atomically_and_restores_backup_on_failure() {
        let root = temp_root("script");
        let target = root.join("Target.app");
        let staged = root.join("Staged.app");
        let staging = root.join(".hongguo-update-test");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("marker.txt"), b"old").unwrap();
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("marker.txt"), b"new").unwrap();
        fs::create_dir_all(&staging).unwrap();
        let script = staging.join("apply-update.sh");
        fs::write(&script, build_replace_script()).unwrap();
        let backup = staging.join("backup.app");
        // Use a PID that does not exist so the wait loop exits immediately.
        let status = Command::new("/bin/sh")
            .arg(&script)
            .arg("9999999")
            .arg(&target)
            .arg(&staged)
            .arg(&backup)
            .arg(&staging)
            .arg("0")
            .status()
            .unwrap();
        assert!(status.success(), "script failed with {status}");
        assert_eq!(fs::read(target.join("marker.txt")).unwrap(), b"new");
        assert!(!staging.exists());
        let _ = fs::remove_dir_all(root);

        // Failure branch: staged app missing restores the original app.
        let root = temp_root("script-restore");
        let target = root.join("Target.app");
        let staged = root.join("Missing.app");
        let staging = root.join(".hongguo-update-test");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("marker.txt"), b"original").unwrap();
        fs::create_dir_all(&staging).unwrap();
        let script = staging.join("apply-update.sh");
        fs::write(&script, build_replace_script()).unwrap();
        let backup = staging.join("backup.app");
        let status = Command::new("/bin/sh")
            .arg(&script)
            .arg("9999999")
            .arg(&target)
            .arg(&staged)
            .arg(&backup)
            .arg(&staging)
            .arg("0")
            .status()
            .unwrap();
        assert!(!status.success());
        assert_eq!(fs::read(target.join("marker.txt")).unwrap(), b"original");
        assert!(!staging.exists());
        let _ = fs::remove_dir_all(root);
    }
}
