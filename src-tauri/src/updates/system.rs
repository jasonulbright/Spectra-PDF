//! The installed container's update on Windows.
//!
//! The per-machine install and its update stage need administrator rights, so
//! update work runs through a scheduled task as SYSTEM that every signed-in
//! account may start. The task action is fixed at registration and takes no
//! input: it reads the inbox, copies and verifies the request assets into a
//! SYSTEM-private folder, then either prepares a signed stage or applies a
//! previously validated stage. Older installs can still hand it a signed NSIS
//! installer for the 175-to-176 migration.
//!
//! The machine folder is a root of its own under ProgramData. The product's
//! other ProgramData folder is writable by every account, so no SYSTEM write
//! may pass through it.

use std::fs;
#[cfg(windows)]
use std::io::Read;
#[cfg(windows)]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(windows)]
use std::time::{Duration, Instant};

#[cfg(windows)]
use super::proc;
#[cfg(windows)]
use super::source::Artifact;
#[cfg(windows)]
use super::verify;
use super::version::Version;

#[cfg(not(feature = "update-test-source"))]
pub const TASK_PARENT: &str = "\\Spectra PDF";
#[cfg(not(feature = "update-test-source"))]
pub const TASK_FOLDER: &str = "\\Spectra PDF\\System";
#[cfg(not(feature = "update-test-source"))]
pub const TASK_PATH: &str = "\\Spectra PDF\\System\\Update";
#[cfg(feature = "update-test-source")]
pub const TASK_PARENT: &str = "\\Spectra PDF Update Trial";
#[cfg(feature = "update-test-source")]
pub const TASK_FOLDER: &str = "\\Spectra PDF Update Trial\\System";
#[cfg(feature = "update-test-source")]
pub const TASK_PATH: &str = "\\Spectra PDF Update Trial\\System\\Update";
pub const STAGE2_EXE: &str = "spectrapdf-update.exe";
pub const WAITER_EXE: &str = "spectrapdf-update-waiter.exe";
#[cfg(not(feature = "update-test-source"))]
pub const MACHINE_DIR: &str = "Spectra PDF Update";
#[cfg(feature = "update-test-source")]
pub const MACHINE_DIR: &str = "Spectra PDF Update Trial";
#[cfg(not(feature = "update-test-source"))]
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Spectra PDF";
#[cfg(feature = "update-test-source")]
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Spectra PDF Update Trial";
pub const MAIN_EXE: &str = "spectrapdf.exe";
const FIRST_STAGED_INSTALLED_UPDATE: &str = "2026.1129.176";
const MAX_PREPARE_DIAGNOSTIC_CHARS: usize = 512;
#[cfg(windows)]
const TRIAL_READINESS_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(windows)]
const TRIAL_ACTIVATION_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(windows)]
const TRIAL_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(windows)]
const TRIAL_STOP_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(windows)]
const TRIAL_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(windows)]
const APPLY_ACCEPT_TIMEOUT: Duration = Duration::from_secs(10);

fn stage1_should_launch(policy_disabled: bool, prepare_only: bool, recovery_pending: bool, apply_pending: bool) -> bool {
    !policy_disabled || prepare_only || recovery_pending || apply_pending
}

fn legacy_installer_allowed(running: Version) -> bool {
    Version::parse(FIRST_STAGED_INSTALLED_UPDATE).is_some_and(|first| running < first)
}

fn waiter_uses_legacy_fallback(prepared_stage: bool, running: Version) -> bool {
    !prepared_stage && legacy_installer_allowed(running)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CandidateState { Live, Exited(u32), Unknown }

#[cfg(windows)]
enum TrialResult { Activated(Option<u64>), HiddenPassed, Aborted }

fn waiter_should_relaunch(
    relaunch: bool,
    activation_observed: bool,
    candidate: CandidateState,
    swap_pending: bool,
) -> bool {
    relaunch && !swap_pending && match candidate {
        CandidateState::Live => false,
        CandidateState::Exited(0) if activation_observed => false,
        CandidateState::Exited(_) | CandidateState::Unknown => true,
    }
}

fn is_terminal_result_for_run(result: &RunResult, run_id: &str) -> bool {
    result.run_id == run_id && result.outcome != Outcome::Prepared
}

/// The installer's switches for an unattended in-place update. `/D=` must be
/// last and unquoted.
pub fn installer_arguments(instdir: &Path) -> Vec<String> {
    vec![
        "/S".to_string(),
        "/UPDATE".to_string(),
        "/acceptEULA".to_string(),
        format!("/D={}", instdir.display()),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EstimatedSizeRetryRecord {
    version: String,
    size_kib: u32,
}

#[cfg(windows)]
const SDDL_ROOT: &str = "O:BAG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a9;;;AU)";
#[cfg(windows)]
const SDDL_INBOX: &str = "O:BAG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200ab;;;AU)(A;OIIO;FA;;;CO)";
#[cfg(windows)]
const SDDL_RESULTS: &str = "O:BAG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;AU)";
#[cfg(windows)]
const SDDL_PRIVATE: &str = "O:BAG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
/// Installed stage files remain executable by accounts with read access to
/// the install root, while only SYSTEM and administrators may change them.
#[cfg(windows)]
const SDDL_INSTALLED_UPDATE: &str = "O:BAG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;AU)";
#[cfg(windows)]
const SDDL_TASK: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;AU)";

const SID_SYSTEM: &str = "S-1-5-18";
const SID_ADMINISTRATORS: &str = "S-1-5-32-544";
const SID_TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
const SID_CREATOR_OWNER: &str = "S-1-3-0";
const SID_CREATOR_GROUP: &str = "S-1-3-1";

#[derive(Debug, Clone)]
pub struct MachineLayout {
    pub root: PathBuf,
    pub inbox: PathBuf,
    pub results: PathBuf,
    pub system: PathBuf,
    pub verified: PathBuf,
    /// The installer's TEMP and TMP: SYSTEM and Administrators only, created
    /// fresh for each run. SYSTEM's own temp folder can admit other accounts.
    pub installer_temp: PathBuf,
}

impl MachineLayout {
    pub fn under(program_data: &Path) -> Self {
        let root = program_data.join(MACHINE_DIR);
        MachineLayout {
            inbox: root.join("inbox"),
            results: root.join("results"),
            system: root.join("system"),
            verified: root.join("verified"),
            installer_temp: root.join("temp"),
            root,
        }
    }

    pub fn result_path(&self, run_id: &str) -> PathBuf {
        self.results.join(format!("{run_id}.json"))
    }

    pub fn last_result(&self) -> PathBuf {
        self.results.join("last-result.json")
    }

    /// The file stage 2 holds open with no sharing while it runs. The folder
    /// admits only SYSTEM and Administrators, so no other account can hold it
    /// first.
    pub fn stage2_lock(&self) -> PathBuf {
        self.system.join("stage2.lock")
    }

    /// Shared by SYSTEM update workers and held exclusively by setup and
    /// uninstall while they mutate the installed copy.
    pub fn maintenance_lock(&self) -> PathBuf {
        self.system.join("maintenance.lock")
    }

    fn estimated_size_retry(&self) -> PathBuf {
        self.results.join("estimated-size-retry.json")
    }

    /// Serializes stage-one copies and launches without moving a folder that a
    /// stage-two process may still be using.
    pub fn stage1_lock(&self) -> PathBuf {
        self.system.join("stage1.lock")
    }
}

/// A run id is 32 lowercase hexadecimal digits.
pub fn is_run_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn new_run_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn bounded_prepare_diagnostic(text: &str) -> Option<String> {
    let detail: String = text
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_PREPARE_DIAGNOSTIC_CHARS)
        .collect();
    let detail = detail.trim();
    (!detail.is_empty()).then(|| detail.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Installed,
    Prepared,
    Deferred,
    Failed,
}

#[cfg(any(windows, test))]
const INSTALLER_EXIT_DEFERRED: i32 = 73;

#[cfg(any(windows, test))]
fn installer_exit_outcome(code: i32) -> Outcome {
    match code {
        0 => Outcome::Installed,
        INSTALLER_EXIT_DEFERRED => Outcome::Deferred,
        _ => Outcome::Failed,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub run_id: String,
    pub outcome: Outcome,
    pub version: String,
    /// Milliseconds since the Unix epoch.
    pub completed_at_ms: u64,
    #[serde(default)]
    pub usable_at_ms: Option<u64>,
    #[serde(default)]
    pub activation_observed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trial_process: Option<TrialProcess>,
    /// Bounded internal detail from a failed preparation; never rendered raw to the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrialProcess {
    pid: u32,
    started: u64,
}

/// A user-context request for SYSTEM to prepare (never apply) a signed
/// installed update package. Its paths are derived from `run_id`, not input.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareRequest {
    pub run_id: String,
    pub version: String,
    pub automatic: bool,
}

/// A request to apply a fully verified installed stage after the app exits.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyRequest {
    pub run_id: String,
    pub version: String,
    pub requester: RequesterIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequesterIdentity {
    pub sid: String,
    pub session_id: u32,
}

fn requester_identity_matches(expected: &RequesterIdentity, actual: &RequesterIdentity) -> bool {
    expected.session_id == actual.session_id && expected.sid.eq_ignore_ascii_case(&actual.sid)
}

#[cfg(windows)]
pub fn current_requester_identity() -> Result<RequesterIdentity, String> {
    win::current_requester_identity()
}

#[cfg(not(windows))]
pub fn current_requester_identity() -> Result<RequesterIdentity, String> {
    Err("Installed update requests are supported only on Windows".into())
}

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub fn trial_clock_ms() -> u64 {
    #[cfg(windows)]
    { unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } }
    #[cfg(not(windows))]
    { now_millis() }
}

/// What one stage-2 run does with the verified candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyPlan {
    /// The candidate to run, the newest one above the installed version.
    pub install: Option<(String, Version)>,
    /// Candidates answered without running anything: refused ones fail, and
    /// ones at or below the installed version are already installed.
    pub settled: Vec<(String, Outcome, String)>,
    /// Older candidates above the installed version; they take the outcome of
    /// the one that runs.
    pub superseded: Vec<String>,
}

pub fn plan_apply(installed: Version, candidates: Vec<(String, Result<Version, String>)>) -> ApplyPlan {
    let mut settled = Vec::new();
    let mut eligible = Vec::new();
    for (id, verdict) in candidates {
        match verdict {
            Err(_) => settled.push((id, Outcome::Failed, String::new())),
            Ok(version) if version <= installed => {
                settled.push((id, Outcome::Installed, installed.to_string()))
            }
            Ok(version) => eligible.push((id, version)),
        }
    }
    eligible.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut eligible = eligible.into_iter();
    let install = eligible.next();
    ApplyPlan {
        install,
        settled,
        superseded: eligible.map(|(id, _)| id).collect(),
    }
}

/// The run ids in an inbox listing that have both their installer and their
/// signature.
pub fn inbox_pairs(names: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = names
        .iter()
        .filter_map(|name| name.strip_suffix(".exe"))
        .filter(|id| is_run_id(id))
        .filter(|id| names.iter().any(|n| *n == format!("{id}.sig")))
        .map(str::to_string)
        .collect();
    ids.sort();
    ids
}

/// Run ids naming preparation requests in the user-writable inbox.
pub fn prepare_request_ids(names: &[String]) -> Vec<String> {
    let mut ids = Vec::new();
    for name in names {
        let Some(id) = name.strip_suffix(".prepare") else { continue };
        if is_run_id(id) && !ids.iter().any(|found| found == id) {
            ids.push(id.to_string());
        }
    }
    ids.sort();
    ids
}

pub fn apply_request_ids(names: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = names.iter().filter_map(|name| name.strip_suffix(".apply"))
        .filter(|id| is_run_id(id)).map(str::to_string).collect();
    ids.sort();
    ids.dedup();
    ids
}

pub fn prepare_only_requested(explicit: bool, request_ids: &[String]) -> bool {
    explicit || !request_ids.is_empty()
}

/// The ACE rights that let an account change what an elevated process runs.
pub mod risk {
    pub const FILE: u32 = 0x0000_0002 | 0x0000_0004 | 0x0001_0000 | 0x0004_0000 | 0x0008_0000 | 0x1000_0000 | 0x4000_0000;
    pub const INSTALL_DIR: u32 = FILE | 0x0000_0040;
    pub const ANCESTOR: u32 = 0x0000_0040 | 0x0001_0000 | 0x0004_0000 | 0x0008_0000 | 0x1000_0000;
}

/// Whether an allow entry gives a write-capable right to an account outside
/// SYSTEM, Administrators and TrustedInstaller. Inherit-only entries do not
/// apply to the object itself.
pub fn ace_lets_untrusted_write(sid: &str, mask: u32, inherit_only: bool, risky: u32) -> bool {
    if inherit_only || mask & risky == 0 {
        return false;
    }
    !matches!(
        sid,
        SID_SYSTEM | SID_ADMINISTRATORS | SID_TRUSTED_INSTALLER | SID_CREATOR_OWNER | SID_CREATOR_GROUP
    )
}

pub fn owner_is_trusted(sid: &str) -> bool {
    matches!(sid, SID_SYSTEM | SID_ADMINISTRATORS | SID_TRUSTED_INSTALLER)
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn task_xml(exe: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Installs verified Spectra PDF updates.</Description>
  </RegistrationInfo>
  <Principals>
    <Principal id="System">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <ExecutionTimeLimit>PT2H</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="System">
    <Exec>
      <Command>"{}"</Command>
      <Arguments>--system-update</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        xml_escape(&exe.display().to_string())
    )
}

pub fn read_result(path: &Path) -> Option<RunResult> {
    super::portable_update::read_json(path)
}

/// The result at `path` only when it was completed at or after `since_ms`. A
/// run id survives a deferral, so the file can still hold the answer to an
/// earlier attempt.
pub fn fresh_result(path: &Path, since_ms: u64) -> Option<RunResult> {
    read_result(path).filter(|result| result.completed_at_ms >= since_ms)
}

/// Removes the result file of every pair about to be handed to stage 2.
pub fn clear_stale_results(layout: &MachineLayout, pairs: &[String]) {
    for id in pairs {
        let _ = fs::remove_file(layout.result_path(id));
    }
}

/// Removes every `<name>.old-<run id>` folder in `parent`. A folder that
/// still holds an open file stays for a later run.
pub fn remove_set_aside(parent: &Path, name: &str) {
    let prefix = format!("{name}.old-");
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_name) = entry.file_name().into_string() else {
            continue;
        };
        let is_set_aside = file_name.strip_prefix(&prefix).is_some_and(is_run_id);
        let is_plain_dir = entry.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink());
        if is_set_aside && is_plain_dir {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

// ── Windows implementation ────────────────────────────────────────────────

#[cfg(windows)]
mod win {
    use super::*;
    use windows::core::{BSTR, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        GetAce, GetAclInformation, GetSecurityDescriptorDacl, GetSecurityDescriptorGroup, AclSizeInformation,
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
        GROUP_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    };
    use windows::Win32::System::Variant::VARIANT;

    use super::proc::wide;

    pub fn program_data() -> Result<PathBuf, String> {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
        let path = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None) }
            .map_err(|e| format!("Cannot resolve ProgramData: {e}"))?;
        let text = unsafe { path.to_string() };
        unsafe { CoTaskMemFree(Some(path.0 as *const core::ffi::c_void)) };
        let text = text.map_err(|_| "ProgramData is not a valid path".to_string())?;
        let dir = PathBuf::from(text);
        if dir.is_absolute() {
            Ok(dir)
        } else {
            Err("ProgramData is not an absolute path".to_string())
        }
    }

    pub fn current_requester_identity() -> Result<RequesterIdentity, String> {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY};
        use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        let mut session_id = 0;
        unsafe { ProcessIdToSessionId(std::process::id(), &mut session_id) }
            .map_err(|e| format!("Cannot read the update request session: {e}"))?;
        let mut token = HANDLE::default();
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
            .map_err(|e| format!("Cannot read the update request user: {e}"))?;
        let mut buffer = vec![0u8; 1024];
        let mut length = 0;
        let result = unsafe {
            GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), buffer.len() as u32, &mut length)
        };
        unsafe { let _ = CloseHandle(token); }
        result.map_err(|e| format!("Cannot read the update request user: {e}"))?;
        let user = unsafe { &*(buffer.as_ptr() as *const windows::Win32::Security::TOKEN_USER) };
        Ok(RequesterIdentity {
            sid: sid_string(user.User.Sid).ok_or("Cannot read the update request user SID")?,
            session_id,
        })
    }

    pub(super) struct Descriptor(PSECURITY_DESCRIPTOR);

    impl Descriptor {
        pub(super) fn attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.0.0,
                bInheritHandle: false.into(),
            }
        }
    }

    impl Drop for Descriptor {
        fn drop(&mut self) {
            if !self.0 .0.is_null() {
                unsafe {
                    let _ = LocalFree(Some(HLOCAL(self.0 .0)));
                }
            }
        }
    }

    pub(super) fn descriptor(sddl: &str) -> Result<Descriptor, String> {
        let text = wide(std::ffi::OsStr::new(sddl));
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(text.as_ptr()), SDDL_REVISION_1, &mut sd, None)
        }
        .map_err(|e| format!("The security descriptor {sddl} cannot be built: {e}"))?;
        Ok(Descriptor(sd))
    }

    pub fn sddl_is_valid(sddl: &str) -> bool {
        descriptor(sddl).is_ok()
    }

    fn sid_string(sid: PSID) -> Option<String> {
        let mut text = PWSTR::null();
        unsafe { ConvertSidToStringSidW(sid, &mut text) }.ok()?;
        let value = unsafe { text.to_string() }.ok();
        unsafe {
            let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        }
        value
    }

    /// The owner SID and the allow entries of `path`'s DACL. `None` for the
    /// entries means a null DACL, which grants everyone everything.
    #[allow(clippy::type_complexity)]
    fn security_of(path: &Path) -> Result<(String, Option<Vec<(String, u32, bool)>>), String> {
        let name = wide(path.as_os_str());
        let mut owner = PSID::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let status = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(name.as_ptr()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                Some(&mut dacl),
                None,
                &mut sd,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!(
                "Cannot read the permissions of {}: {}",
                path.display(),
                std::io::Error::from_raw_os_error(status.0 as i32)
            ));
        }
        let sd = Descriptor(sd);
        let owner_sid = sid_string(owner).unwrap_or_default();
        if dacl.is_null() {
            drop(sd);
            return Ok((owner_sid, None));
        }
        let mut info = ACL_SIZE_INFORMATION::default();
        unsafe {
            GetAclInformation(
                dacl,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        }
        .map_err(|e| format!("Cannot read the permissions of {}: {e}", path.display()))?;
        let mut entries = Vec::new();
        for index in 0..info.AceCount {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            unsafe { GetAce(dacl, index, &mut ace) }
                .map_err(|e| format!("Cannot read the permissions of {}: {e}", path.display()))?;
            let header = unsafe { &*(ace as *const ACE_HEADER) };
            const ACCESS_ALLOWED: u8 = 0;
            const ACCESS_ALLOWED_CALLBACK: u8 = 9;
            if header.AceType != ACCESS_ALLOWED && header.AceType != ACCESS_ALLOWED_CALLBACK {
                continue;
            }
            let allowed = unsafe { &*(ace as *const ACCESS_ALLOWED_ACE) };
            let sid = PSID((&allowed.SidStart as *const u32) as *mut core::ffi::c_void);
            let inherit_only = header.AceFlags & 0x08 != 0;
            entries.push((sid_string(sid).unwrap_or_default(), allowed.Mask, inherit_only));
        }
        drop(sd);
        Ok((owner_sid, Some(entries)))
    }

    fn untrusted_in(path: &Path, risky: u32, found: &mut Vec<String>) -> Result<(), String> {
        let (owner, entries) = security_of(path)?;
        if !owner_is_trusted(&owner) {
            found.push(format!("{} is owned by {owner}", path.display()));
        }
        match entries {
            None => found.push(format!("{} has no access list", path.display())),
            Some(entries) => {
                for (sid, mask, inherit_only) in entries {
                    if ace_lets_untrusted_write(&sid, mask, inherit_only, risky) {
                        found.push(format!("{} lets {sid} change it (0x{mask:08x})", path.display()));
                    }
                }
            }
        }
        Ok(())
    }

    /// Every way an account other than SYSTEM, Administrators or
    /// TrustedInstaller could change what the SYSTEM task runs: the
    /// executable, its folder (a planted library), and every folder above it
    /// (a renamed folder replaced by another).
    pub fn untrusted_writers(exe: &Path) -> Result<Vec<String>, String> {
        let mut found = Vec::new();
        untrusted_in(exe, risk::FILE, &mut found)?;
        let mut dir = exe.parent().map(Path::to_path_buf);
        let mut first = true;
        while let Some(current) = dir {
            if current.parent().is_none() {
                break;
            }
            untrusted_in(&current, if first { risk::INSTALL_DIR } else { risk::ANCESTOR }, &mut found)?;
            first = false;
            dir = current.parent().map(Path::to_path_buf);
        }
        Ok(found)
    }

    fn is_reparse(meta: &fs::Metadata) -> bool {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }

    fn create_with(path: &Path, sddl: &str) -> Result<(), String> {
        use windows::Win32::Storage::FileSystem::CreateDirectoryW;
        let name = wide(path.as_os_str());
        let attempt = |sddl: &str| -> Result<(), windows::core::Error> {
            let sd = descriptor(sddl).map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e))?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0 .0,
                bInheritHandle: false.into(),
            };
            unsafe { CreateDirectoryW(PCWSTR(name.as_ptr()), Some(&attributes)) }
        };
        match attempt(sddl) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == windows::Win32::Foundation::ERROR_INVALID_OWNER.to_hresult() => {
                attempt(sddl.trim_start_matches("O:BA")).map_err(|e| format!("Cannot create {}: {e}", path.display()))
            }
            Err(error) => Err(format!("Cannot create {}: {error}", path.display())),
        }
    }

    fn reassert(path: &Path, sddl: &str) -> Result<(), String> {
        let sd = descriptor(sddl)?;
        let mut present = windows::core::BOOL::default();
        let mut defaulted = windows::core::BOOL::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        unsafe { GetSecurityDescriptorDacl(sd.0, &mut present, &mut dacl, &mut defaulted) }
            .map_err(|e| format!("Cannot read a security descriptor: {e}"))?;
        let mut group = PSID::default();
        let mut group_defaulted = windows::core::BOOL::default();
        unsafe { GetSecurityDescriptorGroup(sd.0, &mut group, &mut group_defaulted) }
            .map_err(|e| format!("Cannot read a security descriptor: {e}"))?;
        let has_group = !group.0.is_null();
        let mut information = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        if has_group {
            information |= GROUP_SECURITY_INFORMATION;
        }
        let name = wide(path.as_os_str());
        let status = unsafe {
            SetNamedSecurityInfoW(
                PCWSTR(name.as_ptr()),
                SE_FILE_OBJECT,
                information,
                None,
                has_group.then_some(group),
                Some(dacl),
                None,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!(
                "Cannot set the permissions of {}: {}",
                path.display(),
                std::io::Error::from_raw_os_error(status.0 as i32)
            ))
        }
    }

    /// Makes `path` a real folder owned by SYSTEM or Administrators with
    /// exactly `sddl`'s access. A link, or a folder another account owns, is
    /// moved aside and removed first, so no handle opened earlier by another
    /// account reaches the folder that is used.
    pub fn secure_dir(path: &Path, sddl: &str) -> Result<(), String> {
        if let Ok(meta) = fs::symlink_metadata(path) {
            let trusted = !is_reparse(&meta)
                && meta.is_dir()
                && security_of(path).map(|(owner, _)| owner_is_trusted(&owner)).unwrap_or(false);
            if trusted {
                return reassert(path, sddl);
            }
            if is_reparse(&meta) {
                fs::remove_dir(path)
                    .or_else(|_| fs::remove_file(path))
                    .map_err(|e| format!("Cannot remove the link {}: {e}", path.display()))?;
            } else {
                let aside = path.with_file_name(format!(
                    "{}.untrusted-{}",
                    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    new_run_id()
                ));
                fs::rename(path, &aside).map_err(|e| format!("Cannot move {} aside: {e}", path.display()))?;
                let _ = if aside.is_dir() { fs::remove_dir_all(&aside) } else { fs::remove_file(&aside) };
            }
        }
        create_with(path, sddl)
    }

    /// Secures a protected application-owned directory without deleting an
    /// existing journal or backup when its namespace is suspicious. On the
    /// normal path, existing access is inspected read-only; the DACL is reset
    /// only when an untrusted writer is found.
    pub fn secure_protected_dir(path: &Path, sddl: &str) -> Result<(), String> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return create_with(path, sddl),
            Err(error) => return Err(format!("Cannot inspect {}: {error}", path.display())),
        };
        if is_reparse(&metadata) || !metadata.is_dir() {
            return Err(format!("The protected update folder is not a real directory: {}", path.display()));
        }
        let (owner, _) = security_of(path)?;
        if !owner_is_trusted(&owner) {
            return Err(format!("The protected update folder is owned by an untrusted account: {owner}"));
        }
        let mut writers = Vec::new();
        untrusted_in(path, risk::INSTALL_DIR, &mut writers)?;
        if writers.is_empty() { Ok(()) } else { reassert(path, sddl) }
    }

    pub fn secure_layout(layout: &MachineLayout) -> Result<(), String> {
        secure_dir(&layout.root, SDDL_ROOT)?;
        secure_dir(&layout.inbox, SDDL_INBOX)?;
        secure_dir(&layout.results, SDDL_RESULTS)?;
        secure_dir(&layout.system, SDDL_PRIVATE)?;
        secure_dir(&layout.verified, SDDL_PRIVATE)
    }

    /// Remove update state during uninstall while preserving the maintenance
    /// file that the NSIS parent holds exclusively through its post-uninstall
    /// hook. The next install reuses and re-secures this small directory.
    pub fn clean_update_state_for_uninstall(layout: &MachineLayout) -> Result<(), String> {
        let entries = match fs::read_dir(&layout.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("Cannot read {}: {error}", layout.root.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|e| format!("Cannot read {}: {e}", layout.root.display()))?;
            let path = entry.path();
            if entry.file_name().to_string_lossy().eq_ignore_ascii_case("system") {
                for item in fs::read_dir(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))? {
                    let item = item.map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
                    if item.file_name().to_string_lossy().eq_ignore_ascii_case("maintenance.lock") {
                        continue;
                    }
                    remove_update_entry(&item.path())?;
                }
            } else {
                remove_update_entry(&path)?;
            }
        }
        Ok(())
    }

    fn remove_update_entry(path: &Path) -> Result<(), String> {
        let metadata = fs::symlink_metadata(path).map_err(|e| format!("Cannot inspect {}: {e}", path.display()))?;
        let result = if metadata.is_dir() && metadata.file_type().is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        result.map_err(|e| format!("Cannot remove {}: {e}", path.display()))
    }

    /// Empties a private folder by recreating it. Earlier copies set aside
    /// that could not be removed then (a file still held) are removed now
    /// when possible.
    pub fn renew_private(path: &Path) -> Result<(), String> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if fs::symlink_metadata(path).is_ok() {
            let aside = path.with_file_name(format!("{name}.old-{}", new_run_id()));
            fs::rename(path, &aside).map_err(|e| format!("Cannot clear {}: {e}", path.display()))?;
            let _ = fs::remove_dir_all(&aside);
        }
        if let Some(parent) = path.parent() {
            remove_set_aside(parent, &name);
        }
        create_with(path, SDDL_PRIVATE)
    }

    fn with_task_service<T: Send + 'static>(
        work: impl FnOnce(&windows::Win32::System::TaskScheduler::ITaskService) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        std::thread::spawn(move || {
            use windows::Win32::System::Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
            };
            use windows::Win32::System::TaskScheduler::{ITaskService, TaskScheduler};
            unsafe {
                let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let outcome = (|| {
                    let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| format!("Task Scheduler is unavailable: {}", e.message()))?;
                    service
                        .Connect(&VARIANT::default(), &VARIANT::default(), &VARIANT::default(), &VARIANT::default())
                        .map_err(|e| format!("Cannot connect to Task Scheduler: {}", e.message()))?;
                    work(&service)
                })();
                if init.is_ok() {
                    CoUninitialize();
                }
                outcome
            }
        })
        .join()
        .map_err(|_| "The Task Scheduler thread stopped".to_string())?
    }

    const ERROR_ALREADY_EXISTS_HR: u32 = 0x8007_00B7;

    pub fn register_task(exe: PathBuf) -> Result<(), String> {
        with_task_service(move |service| unsafe {
            use windows::Win32::System::TaskScheduler::{TASK_CREATE_OR_UPDATE, TASK_LOGON_SERVICE_ACCOUNT};
            let root = service
                .GetFolder(&BSTR::from("\\"))
                .map_err(|e| format!("Cannot open the task root: {}", e.message()))?;
            if root.GetFolder(&BSTR::from(TASK_PARENT)).is_err() {
                if let Err(e) = root.CreateFolder(&BSTR::from(TASK_PARENT), &VARIANT::default()) {
                    if e.code().0 as u32 != ERROR_ALREADY_EXISTS_HR {
                        return Err(format!("Cannot create the task folder: {}", e.message()));
                    }
                }
            }
            match root.GetFolder(&BSTR::from(TASK_FOLDER)) {
                Ok(folder) => folder
                    .SetSecurityDescriptor(&BSTR::from(SDDL_TASK), 0)
                    .map_err(|e| format!("Cannot secure the task folder: {}", e.message()))?,
                Err(_) => {
                    root.CreateFolder(&BSTR::from(TASK_FOLDER), &VARIANT::from(SDDL_TASK))
                        .map_err(|e| format!("Cannot create the task folder: {}", e.message()))?;
                }
            }
            root.RegisterTask(
                &BSTR::from(TASK_PATH),
                &BSTR::from(task_xml(&exe).as_str()),
                TASK_CREATE_OR_UPDATE.0,
                &VARIANT::from(SID_SYSTEM),
                &VARIANT::default(),
                TASK_LOGON_SERVICE_ACCOUNT,
                &VARIANT::from(SDDL_TASK),
            )
            .map(|_| ())
            .map_err(|e| format!("Cannot register the update task: {}", e.message()))
        })
    }

    pub fn unregister_task() -> Result<(), String> {
        with_task_service(|service| unsafe {
            let root = service
                .GetFolder(&BSTR::from("\\"))
                .map_err(|e| format!("Cannot open the task root: {}", e.message()))?;
            if let Ok(folder) = root.GetFolder(&BSTR::from(TASK_FOLDER)) {
                let _ = folder.DeleteTask(&BSTR::from("Update"), 0);
            }
            let _ = root.DeleteFolder(&BSTR::from(TASK_FOLDER), 0);
            let _ = root.DeleteFolder(&BSTR::from(TASK_PARENT), 0);
            Ok(())
        })
    }

    pub fn task_present() -> bool {
        with_task_service(|service| unsafe {
            service
                .GetFolder(&BSTR::from(TASK_FOLDER))
                .and_then(|folder| folder.GetTask(&BSTR::from("Update")))
                .map(|_| ())
                .map_err(|e| e.message().to_string())
        })
        .is_ok()
    }

    pub fn run_task() -> Result<(), String> {
        with_task_service(|service| unsafe {
            service
                .GetFolder(&BSTR::from(TASK_FOLDER))
                .and_then(|folder| folder.GetTask(&BSTR::from("Update")))
                .and_then(|task| task.Run(&VARIANT::default()))
                .map(|_| ())
                .map_err(|e| format!("Cannot start the update task: {}", e.message()))
        })
    }

    /// Runs `installer` with the update switches through the elevation
    /// prompt and waits for it. The exit code is the installer's.
    pub fn run_elevated(installer: &Path, instdir: &Path, timeout: Duration) -> Result<u32, String> {
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let verb = wide(std::ffi::OsStr::new("runas"));
        let file = wide(installer.as_os_str());
        let parameters = wide(std::ffi::OsStr::new(&installer_arguments(instdir).join(" ")));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(parameters.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut info) }.map_err(|e| format!("The installer did not start: {}", e.message()))?;
        if info.hProcess.is_invalid() {
            return Err("The installer did not start".to_string());
        }
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
        let waited = unsafe { WaitForSingleObject(info.hProcess, millis) };
        let mut code = 1u32;
        if waited == WAIT_OBJECT_0 {
            let _ = unsafe { GetExitCodeProcess(info.hProcess, &mut code) };
        }
        unsafe {
            let _ = CloseHandle(info.hProcess);
        }
        if waited == WAIT_OBJECT_0 {
            Ok(code)
        } else {
            Err("The installer did not finish in time".to_string())
        }
    }

    /// One instance of stage 2 per machine: the lock file is open with no
    /// sharing for as long as this value lives.
    pub struct MachineLock(#[allow(dead_code)] fs::File);

    impl MachineLock {
        pub fn take(path: &Path) -> Option<Self> {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .ok()?;
            let plain = file
                .metadata()
                .is_ok_and(|m| m.is_file() && m.file_attributes() & 0x400 == 0);
            plain.then_some(MachineLock(file))
        }
    }

    /// Stage 1 and Stage 2 may run together, but both must yield to an
    /// installer or uninstaller holding the same file with no sharing.
    pub struct MaintenanceLease(#[allow(dead_code)] fs::File);

    impl MaintenanceLease {
        pub fn shared(path: &Path) -> Option<Self> {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            const FILE_SHARE_READ_WRITE: u32 = 0x3;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(FILE_SHARE_READ_WRITE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .ok()?;
            let plain = file
                .metadata()
                .is_ok_and(|m| m.is_file() && m.file_attributes() & 0x400 == 0);
            plain.then_some(MaintenanceLease(file))
        }
    }

    /// Opens a file without following a link and refuses a link, a non-file
    /// and a file with more than one name. While the handle is open, no other
    /// handle can write, rename or delete the file; readers and image loads
    /// still succeed.
    pub fn open_held_file(path: &Path) -> Result<fs::File, String> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_SHARE_READ: u32 = 0x1;
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        let meta = file.metadata().map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        if meta.file_attributes() & 0x400 != 0 || !meta.is_file() {
            return Err(format!("{} is not a plain file", path.display()));
        }
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe {
            GetFileInformationByHandle(windows::Win32::Foundation::HANDLE(file.as_raw_handle()), &mut info)
        }
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        if info.nNumberOfLinks != 1 {
            return Err(format!("{} has more than one name", path.display()));
        }
        Ok(file)
    }

    /// Copies `source` to `copy` (which must not exist), opens the copy with
    /// [`open_held_file`] and verifies the bytes read through that handle. The
    /// returned handle keeps the verified bytes in place: it must stay open
    /// until every process that runs the copy has ended.
    pub fn hold_verified_copy(
        source: &Path,
        copy: &Path,
        signature: &minisign_verify::Signature,
        key: &minisign_verify::PublicKey,
        expected: &str,
    ) -> Result<fs::File, String> {
        let cap = Artifact::Installer.cap();
        {
            let input = fs::File::open(source).map_err(|e| format!("Cannot read the installer: {e}"))?;
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(copy)
                .map_err(|e| format!("Cannot copy the installer: {e}"))?;
            std::io::copy(&mut input.take(cap + 1), &mut out).map_err(|e| format!("Cannot copy the installer: {e}"))?;
            out.sync_all().map_err(|e| format!("Cannot copy the installer: {e}"))?;
        }
        let held = open_held_file(copy)?;
        let length = held.metadata().map(|m| m.len()).map_err(|e| format!("Cannot read the installer: {e}"))?;
        if length > cap {
            return Err("The installer is larger than an update can be".to_string());
        }
        verify::verify_reader(&held, signature, key, expected).map_err(|e| e.to_string())?;
        Ok(held)
    }
}

#[cfg(windows)]
pub use win::{
    hold_verified_copy, open_held_file, program_data, register_task, renew_private, run_elevated, run_task, sddl_is_valid,
    secure_layout, task_present, unregister_task, untrusted_writers, MachineLock, MaintenanceLease,
    clean_update_state_for_uninstall,
};

#[cfg(windows)]
pub fn machine_layout() -> Result<MachineLayout, String> {
    Ok(MachineLayout::under(&program_data()?))
}

#[cfg(windows)]
pub fn retry_size_registration_on_launch() {
    if machine_layout().is_ok_and(|layout| layout.estimated_size_retry().is_file()) {
        let _ = run_task();
    }
}

#[cfg(windows)]
mod trial {
    use std::ffi::{OsStr, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_LISTENING, ERROR_SUCCESS, FILETIME, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
        LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Security::{
        DuplicateTokenEx, GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, RevertToSelf, SecurityImpersonation, TOKEN_ASSIGN_PRIMARY,
        TOKEN_DUPLICATE, TOKEN_QUERY, TokenPrimary, TokenSessionId, TokenUser, TOKEN_USER, WinLocalSystemSid,
    };
    use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_MODE,
        FILE_WRITE_DATA, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX, READ_CONTROL, ReadFile,
        SECURITY_IDENTIFICATION, SECURITY_IMPERSONATION, SECURITY_SQOS_PRESENT, SYNCHRONIZE, WriteFile,
    };
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
        GetNamedPipeClientSessionId, GetNamedPipeServerProcessId, GetNamedPipeServerSessionId,
        ImpersonateNamedPipeClient, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS, PeekNamedPipe,
    };
    use windows::Win32::System::Threading::{
        CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentThread, GetExitCodeProcess, GetProcessTimes,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess, OpenThreadToken,
        PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
        PROC_THREAD_ATTRIBUTE_JOB_LIST, ResumeThread, STARTUPINFOEXW, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject,
    };

    use super::*;
    use crate::process_job::ProcessJob;

    // The client gets data and query access without FILE_CREATE_PIPE_INSTANCE.
    const PIPE_SDDL: &str = "O:SYG:SYD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00120083;;;AU)";
    const JOB_SDDL: &str = "O:SYG:SYD:P(A;;GA;;;SY)(A;;GA;;;BA)";
    pub(super) const START_RECORD: &str = "trial-start.json";
    pub(super) const JOB_RECORD: &str = "trial-job.json";
    const VISIBLE: u8 = b'V';
    const HIDDEN: u8 = b'H';
    const READY: u8 = b'R';
    const QUIT: u8 = b'Q';
    const COMMITTED: u8 = b'C';
    const USABLE: u8 = b'U';
    const USABLE_ACK: u8 = b'A';
    const INPUT_ACTIVE: u8 = b'I';
    const INPUT_ACTIVE_ACK: u8 = b'K';
    const INPUT_WINDOW_READY: u8 = b'Z';
    const APPLY_ACCEPTED: u8 = b'Q';
    const INPUT_ENABLE_READY: u8 = b'E';
    const INPUT_ENABLE_ACK: u8 = b'G';
    const INPUT_ABORT: u8 = b'X';
    const WATCH_READY: u8 = b'W';

    #[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub(super) enum Phase { Starting, ReadyToCommit, Committed, Usable }

    #[derive(Clone, serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub(super) struct JobRecord {
        pub(super) run_id: String,
        pub(super) version: String,
        pub(super) from_version: String,
        pub(super) job_id: String,
        pub(super) phase: Phase,
        pub(super) candidate: Option<TrialProcess>,
        #[serde(default)]
        pub(super) usable_at_ms: Option<u64>,
        #[serde(default)]
        pub(super) activation_ready_at_ms: Option<u64>,
        #[serde(default)]
        pub(super) activation_observed: bool,
    }

    /// A visible trial is durable success only after SYSTEM has observed the
    /// candidate's input-ready handshake. A hidden probe has no activation
    /// phase, so its completed Usable state remains sufficient.
    pub(super) fn is_committed(record: &JobRecord) -> bool {
        record.phase == Phase::Usable
            && (record.activation_ready_at_ms.is_none() || record.activation_observed)
    }

    fn start_record_identity_matches(grant: &StartRecord, expected: &StartRecord) -> bool {
        grant.run_id == expected.run_id
            && grant.version == expected.version
            && grant.pipe_id == expected.pipe_id
            && grant.process_id == expected.process_id
            && grant.process_started == expected.process_started
            && grant.system_pid == expected.system_pid
            && grant.hidden == expected.hidden
    }

    fn activation_grant_matches(grant: &StartRecord, expected: &StartRecord) -> bool {
        grant.activation_granted && start_record_identity_matches(grant, expected)
    }

    fn publish_activation_grant(path: &Path, expected: &StartRecord) -> Result<(), String> {
        let mut grant = super::super::portable_update::read_json::<StartRecord>(path)
            .ok_or("The protected candidate start record cannot be read")?;
        if !start_record_identity_matches(&grant, expected) || expected.system_pid != std::process::id() {
            return Err("The candidate start record identity changed during activation".into());
        }
        grant.activation_granted = true;
        super::super::portable_update::write_json(path, &grant)
    }

    fn input_release_authorized(signal: Option<u8>, durable_grant: bool) -> bool {
        signal == Some(INPUT_ACTIVE_ACK) || durable_grant
    }

    fn durable_activation_grant(trial: &ClientTrial) -> bool {
        let path = &trial.grant_path;
        if !path.is_file() || !super::untrusted_writers(&path).is_ok_and(|writers| writers.is_empty()) {
            return false;
        }
        let Some(grant) = super::super::portable_update::read_json::<StartRecord>(path) else { return false; };
        activation_grant_matches(&grant, &trial.record)
    }

    pub(super) fn activated_record(record: &JobRecord) -> JobRecord {
        let mut activated = record.clone();
        activated.phase = Phase::Usable;
        activated.activation_observed = true;
        activated.usable_at_ms = None;
        activated
    }

    pub(super) fn window_ready_record(record: &JobRecord, usable_at_ms: u64) -> JobRecord {
        let mut ready = record.clone();
        ready.usable_at_ms = Some(usable_at_ms);
        ready
    }

    pub(super) fn write_job_record(path: &Path, record: &JobRecord) -> Result<(), String> {
        let pending = path.with_extension("pending");
        super::super::portable_update::write_json(&pending, record)?;
        let source = wide(&pending);
        let target = wide(path);
        unsafe {
            MoveFileExW(PCWSTR(source.as_ptr()), PCWSTR(target.as_ptr()), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)
        }.map_err(|e| format!("Cannot persist the installed trial transaction: {e}"))
    }

    #[derive(Clone, serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct StartRecord {
        run_id: String,
        version: String,
        pipe_id: String,
        process_id: u32,
        process_started: u64,
        system_pid: u32,
        hidden: bool,
        #[serde(default)]
        activation_granted: bool,
    }

    struct ClientTrial {
        pipe: Pipe,
        record: StartRecord,
        grant_path: PathBuf,
    }

    static CLIENT_TRIAL: OnceLock<ClientTrial> = OnceLock::new();
    static CLIENT_TRIAL_COMMITTED: AtomicBool = AtomicBool::new(false);

    fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain(Some(0)).collect()
    }

    fn owned(handle: HANDLE) -> OwnedHandle {
        // Every caller receives an owned, successful Win32 handle.
        unsafe { OwnedHandle::from_raw_handle(handle.0) }
    }

    fn raw(handle: &OwnedHandle) -> HANDLE {
        HANDLE(handle.as_raw_handle())
    }

    fn creation_time(process: &OwnedHandle) -> Result<u64, String> {
        let [mut creation, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
        unsafe { GetProcessTimes(raw(process), &mut creation, &mut exit, &mut kernel, &mut user) }
            .map_err(|e| e.to_string())?;
        Ok((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    }

    fn process_is_live(process: &OwnedHandle) -> bool {
        unsafe { WaitForSingleObject(raw(process), 0) == WAIT_TIMEOUT }
    }

    pub(super) struct Pipe(OwnedHandle);

    impl Pipe {
        fn try_clone(&self) -> Result<Self, String> {
            self.0.try_clone().map(Self).map_err(|error| error.to_string())
        }

        fn name(id: &str, endpoint: &str) -> Vec<u16> {
            wide(format!(r"\\.\pipe\SpectraPDF-update-{endpoint}-{id}"))
        }

        fn server(id: &str, endpoint: &str) -> Result<Self, String> {
            Self::server_with_security(id, endpoint, PIPE_SDDL)
        }

        fn server_with_security(id: &str, endpoint: &str, sddl: &str) -> Result<Self, String> {
            let name = Self::name(id, endpoint);
            let descriptor = win::descriptor(sddl)?;
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(name.as_ptr()), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, 256, 256, 0,
                    Some(&descriptor.attributes()),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(format!("Cannot create the update channel: {}", std::io::Error::last_os_error()));
            }
            Ok(Self(owned(handle)))
        }

        fn client(id: &str, endpoint: &str) -> Result<Option<Self>, String> {
            let name = Self::name(id, endpoint);
            let impersonation = if endpoint == "apply" { SECURITY_IMPERSONATION } else { SECURITY_IDENTIFICATION };
            match unsafe {
                CreateFileW(
                    PCWSTR(name.as_ptr()), (FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE | READ_CONTROL).0,
                    FILE_SHARE_MODE(0), None, OPEN_EXISTING, SECURITY_SQOS_PRESENT | impersonation, None,
                )
            } {
                Ok(handle) => Ok(Some(Self(owned(handle)))),
                Err(error) if [ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY].iter().any(|e| error.code() == e.to_hresult()) => Ok(None),
                Err(error) => Err(format!("Cannot open the update channel: {error}")),
            }
        }

        fn accept(&self) -> Result<bool, String> {
            match unsafe { ConnectNamedPipe(raw(&self.0), None) } {
                Ok(()) => Ok(false),
                Err(error) if error.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(true),
                Err(error) if error.code() == ERROR_PIPE_LISTENING.to_hresult() => Ok(false),
                Err(error) if error.code() == ERROR_NO_DATA.to_hresult() => {
                    self.disconnect();
                    Ok(false)
                }
                Err(error) => Err(format!("Cannot accept an update channel connection: {error}")),
            }
        }

        fn disconnect(&self) {
            let _ = unsafe { DisconnectNamedPipe(raw(&self.0)) };
        }

        fn client_pid(&self) -> Result<u32, String> {
            let mut pid = 0;
            unsafe { GetNamedPipeClientProcessId(raw(&self.0), &mut pid) }.map_err(|e| e.to_string())?;
            Ok(pid)
        }

        fn server_is_system(&self, expected_pid: Option<u32>) -> bool {
            let mut pid = 0;
            let mut session = u32::MAX;
            let identified = unsafe {
                GetNamedPipeServerProcessId(raw(&self.0), &mut pid).is_ok()
                    && GetNamedPipeServerSessionId(raw(&self.0), &mut session).is_ok()
            };
            if !identified || session != 0 || expected_pid.is_some_and(|expected| expected != pid) { return false; }
            let mut owner = PSID::default();
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            let result = unsafe {
                GetSecurityInfo(raw(&self.0), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION,
                    Some(&mut owner), None, None, None, Some(&mut descriptor))
            };
            let is_system = result == ERROR_SUCCESS && !owner.0.is_null()
                && unsafe { IsWellKnownSid(owner, WinLocalSystemSid).as_bool() };
            if !descriptor.0.is_null() { unsafe { LocalFree(Some(HLOCAL(descriptor.0))); } }
            is_system
        }

        fn send(&self, message: u8) -> Result<(), String> {
            let mut written = 0;
            unsafe { WriteFile(raw(&self.0), Some(&[message]), Some(&mut written), None) }
                .map_err(|e| format!("Cannot write the update signal: {e}"))?;
            if written == 1 { Ok(()) } else { Err("The update signal was not sent".into()) }
        }

        fn receive(&self) -> Result<Option<u8>, String> {
            let mut message = [0];
            let mut read = 0;
            match unsafe { ReadFile(raw(&self.0), Some(&mut message), Some(&mut read), None) } {
                Ok(()) if read == 1 => Ok(Some(message[0])),
                Ok(()) => Ok(None),
                Err(error) if error.code() == ERROR_NO_DATA.to_hresult() => Ok(None),
                Err(error) => Err(format!("Cannot read the update signal: {error}")),
            }
        }

        pub(super) fn receive_client_signal(&self) -> Result<Option<u8>, String> {
            let mut available = 0;
            unsafe { PeekNamedPipe(raw(&self.0), None, 0, None, Some(&mut available), None) }
                .map_err(|e| format!("Cannot inspect the update signal: {e}"))?;
            if available == 0 { Ok(None) } else { self.receive() }
        }

        fn requesting_token(&self, expected: &RequesterIdentity) -> Result<Option<OwnedHandle>, String> {
            let mut session = 0;
            unsafe { GetNamedPipeClientSessionId(raw(&self.0), &mut session) }.map_err(|e| e.to_string())?;
            if session == 0 || session != expected.session_id { return Ok(None); }
            let mut token = HANDLE::default();
            unsafe { ImpersonateNamedPipeClient(raw(&self.0)) }.map_err(|e| e.to_string())?;
            let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY | TOKEN_DUPLICATE, true, &mut token) };
            if unsafe { RevertToSelf() }.is_err() { std::process::abort(); }
            opened.map_err(|e| e.to_string())?;
            let token = owned(token);
            let mut token_session = 0_u32;
            let mut size = 0;
            unsafe {
                GetTokenInformation(raw(&token), TokenSessionId, Some((&mut token_session as *mut u32).cast()), 4, &mut size)
            }.map_err(|e| e.to_string())?;
            if token_session != session {
                return Ok(None);
            }
            let mut user_buffer = vec![0u8; 1024];
            unsafe {
                GetTokenInformation(raw(&token), TokenUser, Some(user_buffer.as_mut_ptr().cast()), user_buffer.len() as u32, &mut size)
            }.map_err(|e| e.to_string())?;
            let user = unsafe { &*(user_buffer.as_ptr() as *const TOKEN_USER) };
            let mut sid_text = PWSTR::null();
            unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid_text) }.map_err(|e| e.to_string())?;
            let sid = unsafe { sid_text.to_string() }.map_err(|e| e.to_string())?;
            unsafe { let _ = LocalFree(Some(HLOCAL(sid_text.0.cast()))); }
            if !requester_identity_matches(expected, &RequesterIdentity { sid, session_id: token_session }) {
                return Ok(None);
            }
            let mut primary = HANDLE::default();
            unsafe {
                DuplicateTokenEx(raw(&token), TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
                    None, SecurityImpersonation, TokenPrimary, &mut primary)
            }.map_err(|e| e.to_string())?;
            Ok(Some(owned(primary)))
        }
    }

    pub(super) struct UserRequest {
        token: OwnedHandle,
        requester_sid: String,
        hidden: bool,
        pipe: Pipe,
        waiter_pid: u32,
    }

    impl UserRequest {
        pub(super) fn acknowledge(&self) -> Result<(), String> {
            self.pipe.send(APPLY_ACCEPTED)
        }

        fn wait_for_candidate_watch(&self, timeout: Duration) -> Result<(), String> {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                if self.pipe.client_pid() != Ok(self.waiter_pid) {
                    return Err("The update waiter changed during candidate admission".into());
                }
                if let Some(signal) = self.pipe.receive()? {
                    if signal == WATCH_READY { return Ok(()); }
                    return Err("The update waiter sent an invalid candidate watch signal".into());
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err("The update waiter did not retain the candidate process handle".into())
        }
    }

    pub(super) fn receive_request(run_id: &str, expected: &RequesterIdentity) -> Result<UserRequest, String> {
        receive_request_with_security(run_id, expected, PIPE_SDDL)
    }

    fn receive_request_with_security(
        run_id: &str,
        expected: &RequesterIdentity,
        security: &str,
    ) -> Result<UserRequest, String> {
        let pipe = Pipe::server_with_security(run_id, "apply", security)?;
        let deadline = Instant::now() + TRIAL_REQUEST_TIMEOUT;
        let mut idle_since: Option<Instant> = None;
        while Instant::now() < deadline {
            if pipe.accept()? {
                match pipe.receive() {
                    Ok(Some(mode @ (VISIBLE | HIDDEN))) => match pipe.requesting_token(expected) {
                        Ok(Some(token)) => {
                            let waiter_pid = pipe.client_pid()?;
                            return Ok(UserRequest {
                                token, requester_sid: expected.sid.clone(), hidden: mode == HIDDEN,
                                pipe: pipe.try_clone()?, waiter_pid,
                            });
                        }
                        Ok(None) | Err(_) => pipe.disconnect(),
                    },
                    // The waiter performs SYSTEM ownership checks after opening
                    // the pipe. Give that legitimate handshake time to send
                    // before evicting an idle peer that could otherwise hold
                    // the single pipe instance indefinitely.
                    Ok(None) => {
                        let since = *idle_since.get_or_insert_with(Instant::now);
                        if since.elapsed() >= Duration::from_millis(750) {
                            pipe.disconnect();
                            idle_since = None;
                        }
                    }
                    _ => pipe.disconnect(),
                }
            } else {
                idle_since = None;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err("The requesting user session did not connect to the update task".into())
    }

    pub(super) fn request(run_id: &str, relaunch: bool) -> Result<Option<Pipe>, String> {
        let Some(pipe) = Pipe::client(run_id, "apply")? else { return Ok(None); };
        if !pipe.server_is_system(None) {
            return Err("SYSTEM does not own the installed update channel".into());
        }
        pipe.send(if relaunch { VISIBLE } else { HIDDEN })?;
        // A successful WriteFile alone does not prove SYSTEM retained the
        // request; the pipe could have been evicted at the idle-peer deadline.
        // Retry on the next waiter iteration unless SYSTEM confirms admission.
        let deadline = Instant::now() + APPLY_ACCEPT_TIMEOUT;
        while Instant::now() < deadline {
            match pipe.receive_client_signal() {
                Ok(Some(APPLY_ACCEPTED)) => return Ok(Some(pipe)),
                Ok(Some(_)) => return Err("SYSTEM returned an invalid apply admission reply".into()),
                Ok(None) => std::thread::sleep(Duration::from_millis(15)),
                Err(_) => return Ok(None),
            }
        }
        Ok(None)
    }

    pub(super) fn acknowledge_candidate_watch(pipe: &Pipe) -> Result<(), String> {
        pipe.send(WATCH_READY)
    }

    struct Environment(*mut c_void);

    impl Drop for Environment {
        fn drop(&mut self) {
            let _ = unsafe { DestroyEnvironmentBlock(self.0) };
        }
    }

    struct Attributes {
        list: LPPROC_THREAD_ATTRIBUTE_LIST,
        _storage: Vec<usize>,
    }

    impl Attributes {
        fn for_job(job: &HANDLE) -> Result<Self, String> {
            let mut bytes = 0;
            let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut bytes) };
            if bytes == 0 { return Err("Cannot size the update launch attributes".into()); }
            let mut storage = vec![0_usize; bytes.div_ceil(std::mem::size_of::<usize>())];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
            unsafe { InitializeProcThreadAttributeList(Some(list), 1, None, &mut bytes) }
                .map_err(|e| e.to_string())?;
            let attributes = Self { list, _storage: storage };
            unsafe {
                UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                    Some((job as *const HANDLE).cast()), std::mem::size_of::<HANDLE>(), None, None)
            }.map_err(|e| e.to_string())?;
            Ok(attributes)
        }
    }

    impl Drop for Attributes {
        fn drop(&mut self) { unsafe { DeleteProcThreadAttributeList(self.list); } }
    }

    struct Candidate {
        process: OwnedHandle,
        thread: OwnedHandle,
        id: u32,
    }

    fn candidate_process_sddl(user_sid: &str) -> String {
        format!("O:SYG:SYD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00101000;;;{user_sid})")
    }

    fn candidate_thread_sddl(user_sid: &str) -> String {
        format!("O:SYG:SYD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100800;;;{user_sid})")
    }

    impl Candidate {
        fn spawn(instdir: &Path, token: &OwnedHandle, user_sid: &str, job: &ProcessJob) -> Result<Self, String> {
            let mut environment = std::ptr::null_mut();
            unsafe { CreateEnvironmentBlock(&mut environment, Some(raw(token)), false) }
                .map_err(|e| e.to_string())?;
            let environment = Environment(environment);
            let job_handle = job.handle();
            let attributes = Attributes::for_job(&job_handle)?;
            // The child runs as the requesting user, but same-user peers must
            // not be able to terminate it, inject into it, or rewrite its
            // thread state during the trust trial. The waiter only needs
            // query/synchronize access; SYSTEM and administrators retain full.
            let process_security = win::descriptor(&candidate_process_sddl(user_sid))?;
            let thread_security = win::descriptor(&candidate_thread_sddl(user_sid))?;
            let process_attributes = process_security.attributes();
            let thread_attributes = thread_security.attributes();
            let mut desktop = wide(r"winsta0\default");
            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = std::mem::size_of_val(&startup) as u32;
            startup.StartupInfo.lpDesktop = PWSTR(desktop.as_mut_ptr());
            startup.lpAttributeList = attributes.list;
            let executable = wide(instdir.join(MAIN_EXE));
            let directory = wide(instdir);
            let mut process = PROCESS_INFORMATION::default();
            unsafe {
                CreateProcessAsUserW(Some(raw(token)), PCWSTR(executable.as_ptr()), None,
                    Some(&process_attributes as *const _), Some(&thread_attributes as *const _),
                    false, CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                    Some(environment.0.cast_const()), PCWSTR(directory.as_ptr()), &startup.StartupInfo, &mut process)
            }.map_err(|e| format!("Cannot launch Spectra PDF in the requesting session: {e}"))?;
            Ok(Self { process: owned(process.hProcess), thread: owned(process.hThread), id: process.dwProcessId })
        }
    }

    fn job_name(job_id: &str) -> Vec<u16> { wide(format!(r"Global\SpectraPDF-update-trial-{job_id}")) }

    pub(super) fn create_job(job_id: &str) -> Result<ProcessJob, String> {
        let name = job_name(job_id);
        let descriptor = win::descriptor(JOB_SDDL)?;
        ProcessJob::create_trial(PCWSTR(name.as_ptr()), &descriptor.attributes())
    }

    pub(super) fn stop_old_job(record: &JobRecord) -> Result<(), String> {
        if !is_run_id(&record.job_id) { return Err("The installed trial job identity is invalid".into()); }
        let name = job_name(&record.job_id);
        if let Some(job) = ProcessJob::open_trial(PCWSTR(name.as_ptr()))? {
            if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                return Err("The previous update process group has not exited".into());
            }
        } else if let Some(identity) = &record.candidate {
            // A disarmed job loses its name when its last handle closes.
            // Wait for the exact candidate before rolling back its files.
            if let Some(process) = open_exact_process(identity, true)? {
                unsafe { WaitForSingleObject(raw(&process), TRIAL_CLOSE_TIMEOUT.as_millis() as u32); }
                if process_is_live(&process) {
                    unsafe { TerminateProcess(raw(&process), 1) }.map_err(|e| e.to_string())?;
                    unsafe { WaitForSingleObject(raw(&process), TRIAL_STOP_TIMEOUT.as_millis() as u32); }
                    if process_is_live(&process) {
                        return Err("The previous update trial process has not exited".into());
                    }
                }
            }
        }
        Ok(())
    }

    fn open_exact_process(identity: &TrialProcess, terminate: bool) -> Result<Option<OwnedHandle>, String> {
        let mut rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        if terminate { rights |= PROCESS_TERMINATE; }
        let process = match unsafe { OpenProcess(rights, false, identity.pid) } {
            Ok(handle) => owned(handle),
            Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        if creation_time(&process)? != identity.started { return Ok(None); }
        Ok(Some(process))
    }

    pub(super) struct CandidateObserver {
        identity: TrialProcess,
        process: OwnedHandle,
    }

    impl CandidateObserver {
        pub(super) fn state(&self) -> super::CandidateState {
            if process_is_live(&self.process) { return super::CandidateState::Live; }
            let mut code = 0;
            if unsafe { GetExitCodeProcess(raw(&self.process), &mut code) }.is_ok() {
                super::CandidateState::Exited(code)
            } else {
                super::CandidateState::Unknown
            }
        }

        pub(super) fn matches(&self, identity: &TrialProcess) -> bool { &self.identity == identity }

        pub(super) fn wait_for_exit(&self, timeout: Duration) -> super::CandidateState {
            unsafe { WaitForSingleObject(raw(&self.process), timeout.as_millis().min(u32::MAX as u128) as u32); }
            self.state()
        }
    }

    pub(super) fn observe_candidate(instdir: &Path, run_id: &str, version: &str) -> Option<CandidateObserver> {
        let path = super::super::portable_update::Layout::new(instdir).dir.join(START_RECORD);
        let record: StartRecord = super::super::portable_update::read_json(&path)?;
        if record.run_id != run_id || record.version != version { return None; }
        let identity = TrialProcess { pid: record.process_id, started: record.process_started };
        observe_candidate_identity(&identity)
    }

    pub(super) fn observe_candidate_identity(identity: &TrialProcess) -> Option<CandidateObserver> {
        open_exact_process(identity, false).ok().flatten().map(|process| CandidateObserver {
            identity: identity.clone(), process,
        })
    }

    pub(super) fn wait_for_candidate_exit(record: &JobRecord, timeout: Duration) -> Result<bool, String> {
        let Some(identity) = &record.candidate else { return Ok(true) };
        let Some(process) = open_exact_process(identity, true)? else { return Ok(true) };
        unsafe { WaitForSingleObject(raw(&process), timeout.as_millis() as u32); }
        Ok(!process_is_live(&process))
    }

    fn peer_is_candidate(pipe: &Pipe, candidate: &Candidate, started: u64) -> bool {
        pipe.client_pid() == Ok(candidate.id)
            && process_is_live(&candidate.process)
            && creation_time(&candidate.process) == Ok(started)
    }

    pub(super) fn run_candidate(
        app_layout: &super::super::portable_update::Layout, request: &UserRequest,
        job: &ProcessJob, transaction_path: &Path, transaction: &mut JobRecord,
    ) -> Result<TrialResult, String> {
        let pipe_id = new_run_id();
        let pipe = Pipe::server(&pipe_id, "trial")?;
        let candidate = Candidate::spawn(&app_layout.root, &request.token, &request.requester_sid, job)?;
        let started = creation_time(&candidate.process)?;
        transaction.candidate = Some(TrialProcess { pid: candidate.id, started });
        write_job_record(transaction_path, transaction)?;
        let record = StartRecord {
            run_id: transaction.run_id.clone(), version: transaction.version.clone(), pipe_id, process_id: candidate.id,
            process_started: started, system_pid: std::process::id(),
            hidden: request.hidden, activation_granted: false,
        };
        super::super::portable_update::write_json(&app_layout.dir.join(START_RECORD), &record)?;
        if !request.hidden { request.wait_for_candidate_watch(TRIAL_CLOSE_TIMEOUT)?; }
        if unsafe { ResumeThread(raw(&candidate.thread)) } != 1 {
            return Err("Cannot resume the supervised update trial".into());
        }
        if !await_candidate_signal(&pipe, &candidate, started, READY, TRIAL_READINESS_TIMEOUT)? {
            return Err("The update trial did not report a usable window in time".into());
        }
        transaction.phase = Phase::ReadyToCommit;
        write_job_record(transaction_path, transaction)?;
        if request.hidden {
            pipe.send(QUIT)?;
            let waited = unsafe { WaitForSingleObject(raw(&candidate.process), TRIAL_CLOSE_TIMEOUT.as_millis() as u32) };
            if waited != WAIT_OBJECT_0 {
                if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                    return Err("The hidden update trial did not exit before its deadline".into());
                }
                return Err("The hidden update trial did not exit cleanly".into());
            }
            let mut exit_code = u32::MAX;
            unsafe { GetExitCodeProcess(raw(&candidate.process), &mut exit_code) }
                .map_err(|error| format!("Cannot read the hidden trial exit code: {error}"))?;
            if exit_code != 0 {
                if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                    return Err("The failed hidden update trial process group has not exited".into());
                }
                return Err(format!("The hidden update trial exited with code {exit_code}"));
            }
            if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                return Err("The hidden update trial process group has not exited".into());
            }
        } else {
            job.disarm_kill_on_close()?;
            if !process_is_live(&candidate.process) {
                return Err("The update trial exited before release".into());
            }
        }
        transaction.phase = Phase::Committed;
        write_job_record(transaction_path, transaction)?;
        if !request.hidden {
            if pipe.send(COMMITTED).is_err()
                || !await_candidate_signal(&pipe, &candidate, started, USABLE, TRIAL_CLOSE_TIMEOUT)? {
                return Err("The update trial did not confirm an input-ready window".into());
            }
            if pipe.send(USABLE_ACK).is_err() {
                if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                    return Err("The update committed but its fenced candidate did not exit after acknowledgment loss".into());
                }
                return Ok(TrialResult::Aborted);
            }
            if !await_candidate_signal(&pipe, &candidate, started, INPUT_ENABLE_READY, TRIAL_CLOSE_TIMEOUT)? {
                if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                    return Err("The committed update did not authorize input and its process group did not exit".into());
                }
                return Ok(TrialResult::Aborted);
            }
            let mut activation_record = transaction.clone();
            activation_record.activation_ready_at_ms = Some(trial_clock_ms());
            write_job_record(transaction_path, &activation_record)?;
            *transaction = activation_record;
            if pipe.send(INPUT_ENABLE_ACK).is_err() {
                if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                    return Err("The update committed but its input-fenced candidate did not exit after acknowledgment loss".into());
                }
                return Ok(TrialResult::Aborted);
            }
            let activation_deadline = Instant::now() + TRIAL_ACTIVATION_TIMEOUT;
            loop {
                let remaining = activation_deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                        return Err("The timed out update trial process group has not exited".into());
                    }
                    return Ok(TrialResult::Aborted);
                }
                let activation = await_candidate_activation(&pipe, &candidate, started, remaining)?;
                match activation {
                Some(true) => {
                    let active_record = activated_record(transaction);
                    if write_job_record(transaction_path, &active_record).is_err() {
                        if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                            return Err("The candidate could not be stopped after its activation record failed".into());
                        }
                        return Err("Cannot persist the activated update trial".into());
                    }
                    *transaction = active_record.clone();
                    // SYSTEM's private journal commits the update. Also publish
                    // an exact, read-only-to-users grant in the installed update
                    // directory before the reply: the candidate cannot read the
                    // SYSTEM journal if the pipe reply is lost.
                    let grant_path = app_layout.dir.join(START_RECORD);
                    let grant_published = publish_activation_grant(&grant_path, &record);
                    if let Err(error) = &grant_published {
                        eprintln!("[update] cannot publish candidate activation grant; using the live pipe ACK: {error}");
                    }
                    // A failed pipe write is ambiguous. The exact durable grant
                    // lets this process continue, so keep listening for a real
                    // first-window signal instead of ending cleanup immediately.
                    // Grant publication failure never suppresses a working ACK.
                    let ack_sent = pipe.send(INPUT_ACTIVE_ACK).is_ok();
                    if !ack_sent && grant_published.is_err() {
                        return Ok(TrialResult::Activated(None));
                    }
                    // The native activation callback returns only after the
                    // durable ACK and input-fence release. Its follow-up
                    // signal marks the first point at which the UI thread can
                    // dispatch ordinary input. Missing evidence is a failed
                    // timing sample, never a synthetic pass.
                    let window_ready = await_candidate_signal(
                        &pipe, &candidate, started, INPUT_WINDOW_READY, TRIAL_ACTIVATION_TIMEOUT,
                    ).unwrap_or(false);
                    if window_ready {
                        let usable_at_ms = trial_clock_ms();
                        let ready_record = window_ready_record(transaction, usable_at_ms);
                        if write_job_record(transaction_path, &ready_record).is_ok() {
                            *transaction = ready_record;
                            return Ok(TrialResult::Activated(Some(usable_at_ms)));
                        }
                    }
                    // First-window reporting is measurement after the durable
                    // commit. A missing signal or failed metric write must not
                    // terminate a possibly usable app or discard user work.
                    return Ok(TrialResult::Activated(None));
                }
                Some(false) => {
                    if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                        return Err("The update candidate aborted input activation but its process group did not exit".into());
                    }
                    return Ok(TrialResult::Aborted);
                }
                None => {
                    if trial::wait_for_candidate_exit(transaction, Duration::from_millis(250)).unwrap_or(false) {
                        if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                            return Err("The committed update candidate exited but its process group did not".into());
                        }
                        return Ok(TrialResult::Aborted);
                    }
                }
                }
            }
        }
        let mut usable_record = transaction.clone();
        usable_record.phase = Phase::Usable;
        write_job_record(transaction_path, &usable_record)?;
        *transaction = usable_record;
        Ok(TrialResult::HiddenPassed)
    }

    fn await_candidate_signal(pipe: &Pipe, candidate: &Candidate, started: u64, message: u8, timeout: Duration) -> Result<bool, String> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline && process_is_live(&candidate.process) {
            if pipe.accept()? {
                if !peer_is_candidate(pipe, candidate, started) {
                    pipe.disconnect();
                } else if pipe.receive()? == Some(message) && peer_is_candidate(pipe, candidate, started) {
                    return Ok(true);
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(false)
    }

    fn await_candidate_activation(pipe: &Pipe, candidate: &Candidate, started: u64, timeout: Duration) -> Result<Option<bool>, String> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline && process_is_live(&candidate.process) {
            if pipe.accept()? {
                if !peer_is_candidate(pipe, candidate, started) {
                    pipe.disconnect();
                } else if let Some(signal) = pipe.receive()? {
                    if !peer_is_candidate(pipe, candidate, started) { pipe.disconnect(); }
                    else if signal == INPUT_ACTIVE { return Ok(Some(true)); }
                    else if signal == INPUT_ABORT { return Ok(Some(false)); }
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(None)
    }

    pub fn authorize_trial_start(instdir: &Path) -> bool {
        let app_layout = super::super::portable_update::Layout::new(instdir);
        let path = app_layout.dir.join(START_RECORD);
        let Some(record) = super::super::portable_update::read_json::<StartRecord>(&path) else { return false; };
        if record.process_id != std::process::id() || record.version != Version::running().to_string()
            || !is_run_id(&record.run_id) || !is_run_id(&record.pipe_id)
            || proc::creation_time(record.process_id) != Some(record.process_started)
            || !untrusted_writers(&path).is_ok_and(|writers| writers.is_empty()) {
            return false;
        }
        let Ok(Some(pipe)) = Pipe::client(&record.pipe_id, "trial") else { return false; };
        pipe.server_is_system(Some(record.system_pid)) && CLIENT_TRIAL.set(ClientTrial { pipe, record, grant_path: path }).is_ok()
    }

    pub fn trial_is_hidden() -> Option<bool> { CLIENT_TRIAL.get().map(|trial| trial.record.hidden) }

    pub fn trial_run_id() -> Option<String> { CLIENT_TRIAL.get().map(|trial| trial.record.run_id.clone()) }

    pub fn trial_blocks_input() -> bool {
        CLIENT_TRIAL.get().is_some() && !CLIENT_TRIAL_COMMITTED.load(Ordering::Acquire)
    }

    pub fn report_trial_usable() -> Result<(), String> {
        let Some(trial) = CLIENT_TRIAL.get() else { return Err("This process has no installed update trial".into()); };
        trial.pipe.send(USABLE)?;
        let deadline = Instant::now() + TRIAL_CLOSE_TIMEOUT;
        while Instant::now() < deadline {
            if let Some(signal) = trial.pipe.receive_client_signal()? {
                if signal != USABLE_ACK { return Err("SYSTEM returned an invalid usability reply".into()); }
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err("SYSTEM did not durably accept the usable update trial".into())
    }

    pub fn report_trial_input_active() -> Result<(), String> {
        let Some(trial) = CLIENT_TRIAL.get() else { return Err("This process has no installed update trial".into()); };
        trial.pipe.send(INPUT_ENABLE_READY)?;
        let deadline = Instant::now() + TRIAL_CLOSE_TIMEOUT;
        while Instant::now() < deadline {
            if let Some(signal) = trial.pipe.receive_client_signal()? {
                if signal != INPUT_ENABLE_ACK { return Err("SYSTEM returned an invalid input enable reply".into()); }
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err("SYSTEM did not durably authorize input activation".into())
    }

    pub fn report_trial_input_confirmed() -> Result<(), String> {
        let Some(trial) = CLIENT_TRIAL.get() else { return Err("This process has no installed update trial".into()); };
        trial.pipe.send(INPUT_ACTIVE)?;
        let deadline = Instant::now() + TRIAL_ACTIVATION_TIMEOUT;
        let grant_check_at = Instant::now() + Duration::from_millis(100);
        while Instant::now() < deadline {
            match trial.pipe.receive_client_signal() {
                Ok(Some(INPUT_ACTIVE_ACK)) => return Ok(()),
                Ok(Some(signal)) => {
                    if input_release_authorized(Some(signal), durable_activation_grant(trial)) { return Ok(()); }
                    return Err("SYSTEM returned an invalid activation reply".into());
                }
                Ok(None) => {}
                Err(_) => {
                    if input_release_authorized(None, durable_activation_grant(trial)) { return Ok(()); }
                    return Err("SYSTEM did not durably authorize input activation".into());
                }
            }
            if Instant::now() >= grant_check_at
                && input_release_authorized(None, durable_activation_grant(trial)) { return Ok(()); }
            std::thread::sleep(Duration::from_millis(15));
        }
        if input_release_authorized(None, durable_activation_grant(trial)) { return Ok(()); }
        Err("SYSTEM did not durably accept the input-ready update trial".into())
    }

    pub fn report_trial_input_aborted() -> Result<(), String> {
        let Some(trial) = CLIENT_TRIAL.get() else { return Err("This process has no installed update trial".into()); };
        trial.pipe.send(INPUT_ABORT)
    }

    pub fn release_trial_input() {
        CLIENT_TRIAL_COMMITTED.store(true, Ordering::Release);
    }

    pub fn report_trial_window_ready() -> Result<(), String> {
        let Some(trial) = CLIENT_TRIAL.get() else { return Err("This process has no installed update trial".into()); };
        trial.pipe.send(INPUT_WINDOW_READY)
    }

    pub fn report_trial_readiness() -> Result<bool, String> {
        let Some(trial) = CLIENT_TRIAL.get() else { return Ok(false); };
        trial.pipe.send(READY)?;
        let expected_signal = if trial.record.hidden { QUIT } else { COMMITTED };
        let deadline = Instant::now() + TRIAL_STOP_TIMEOUT;
        while Instant::now() < deadline {
            if trial.pipe.receive_client_signal()? == Some(expected_signal) { return Ok(true); }
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(false)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};

        #[test]
        fn durable_input_release_grant_is_bound_to_the_committed_candidate() {
            let start = StartRecord {
                run_id: "run-a".to_string(),
                version: "2026.1205.177".to_string(),
                pipe_id: "pipe-a".to_string(),
                process_id: 412,
                process_started: 9_876,
                system_pid: 100,
                hidden: false,
                activation_granted: true,
            };
            assert!(activation_grant_matches(&start, &start));
            assert!(input_release_authorized(None, activation_grant_matches(&start, &start)),
                "the exact durable commit authorizes input when the pipe ACK is lost");
            assert!(input_release_authorized(Some(INPUT_ACTIVE_ACK), false),
                "the normal pipe ACK remains sufficient");
            assert!(!input_release_authorized(None, false),
                "a missing ACK without a durable commit must keep input fenced");

            let mut wrong_run = start.clone();
            wrong_run.run_id = "run-b".to_string();
            assert!(!activation_grant_matches(&wrong_run, &start));

            let mut wrong_version = start.clone();
            wrong_version.version = "2026.1205.178".to_string();
            assert!(!activation_grant_matches(&wrong_version, &start));

            let mut wrong_process = start.clone();
            wrong_process.process_id += 1;
            assert!(!activation_grant_matches(&wrong_process, &start));

            let mut reused_process_id = start.clone();
            reused_process_id.process_started += 1;
            assert!(!activation_grant_matches(&reused_process_id, &start));

            let mut ungranted = start.clone();
            ungranted.activation_granted = false;
            assert!(!activation_grant_matches(&ungranted, &start));

            let mut wrong_coordinator = start.clone();
            wrong_coordinator.system_pid += 1;
            assert!(!activation_grant_matches(&wrong_coordinator, &start),
                "a grant cannot authorize input for a different coordinator");
        }

        #[test]
        fn activation_grant_is_persisted_by_replacing_the_protected_start_record() {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join(START_RECORD);
            let system_pid = std::process::id();
            let start = StartRecord {
                run_id: "run-file".to_string(),
                version: "2026.1205.177".to_string(),
                pipe_id: "pipe-file".to_string(),
                process_id: 412,
                process_started: 9_876,
                system_pid,
                hidden: false,
                activation_granted: false,
            };
            super::super::super::portable_update::write_json(&path, &start).unwrap();
            publish_activation_grant(&path, &start).unwrap();
            let persisted = super::super::super::portable_update::read_json::<StartRecord>(&path).unwrap();
            assert!(activation_grant_matches(&persisted, &start));
            assert!(input_release_authorized(None, activation_grant_matches(&persisted, &start)));
        }

        #[test]
        fn candidate_process_and_thread_acl_allow_observation_but_not_peer_mutation() {
            let user = "S-1-5-21-11-22-33-1001";
            let process = candidate_process_sddl(user);
            let thread = candidate_thread_sddl(user);
            assert!(process.starts_with("O:SYG:SYD:P"));
            assert!(process.contains("(A;;0x00101000;;;S-1-5-21-11-22-33-1001)"));
            assert!(thread.contains("(A;;0x00100800;;;S-1-5-21-11-22-33-1001)"));
            assert!(!process.contains("GA;;;S-1-5-21-11-22-33-1001"));
            assert!(!thread.contains("GA;;;S-1-5-21-11-22-33-1001"));
        }

        #[test]
        fn the_update_pipe_binds_readiness_to_the_connected_process() {
            let id = new_run_id();
            let security = "D:(A;;GA;;;WD)";
            let pipe = Pipe::server_with_security(&id, "test", security).unwrap();
            assert!(Pipe::server_with_security(&id, "test", security).is_err());
            let client = Pipe::client(&id, "test").unwrap().unwrap();
            client.send(READY).unwrap();
            assert!(pipe.accept().unwrap());

            let pid = std::process::id();
            let process = owned(unsafe {
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid)
            }.unwrap());
            let thread = process.try_clone().unwrap();
            let started = creation_time(&process).unwrap();
            let mut candidate = Candidate { process, thread, id: pid };
            assert!(peer_is_candidate(&pipe, &candidate, started));
            assert!(!peer_is_candidate(&pipe, &candidate, started + 1));
            candidate.id += 1;
            assert!(!peer_is_candidate(&pipe, &candidate, started));
            assert_eq!(pipe.receive().unwrap(), Some(READY));
            assert_eq!(pipe.receive().unwrap(), None);
            assert_eq!(client.receive_client_signal().unwrap(), None);
            pipe.send(COMMITTED).unwrap();
            assert_eq!(client.receive_client_signal().unwrap(), Some(COMMITTED));
            client.send(USABLE).unwrap();
            assert_eq!(pipe.receive().unwrap(), Some(USABLE));
        }

        #[test]
        fn a_waiter_observer_keeps_the_exact_candidate_exit_code() {
            let mut child = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Milliseconds 750"])
                .spawn().unwrap();
            let process = owned(unsafe {
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, child.id())
            }.unwrap());
            let identity = TrialProcess { pid: child.id(), started: creation_time(&process).unwrap() };
            let observer = observe_candidate_identity(&identity).unwrap();
            assert!(observer.matches(&identity));
            assert_eq!(observer.state(), super::super::CandidateState::Live);
            assert_eq!(observer.wait_for_exit(Duration::from_millis(10)), super::super::CandidateState::Live,
                "a live candidate cannot hold the updater waiter forever");
            let status = child.wait().unwrap();
            assert_eq!(observer.wait_for_exit(Duration::from_secs(1)), super::super::CandidateState::Exited(status.code().unwrap() as u32));
        }

        #[test]
        fn an_idle_apply_pipe_peer_is_disconnected_before_the_real_requester_arrives() {
            let id = new_run_id();
            let expected = current_requester_identity().unwrap();
            let receiver_id = id.clone();
            let started = Instant::now();
            let receiver = std::thread::spawn(move || receive_request_with_security(&receiver_id, &expected, "D:(A;;GA;;;WD)").map(|request| {
                request.acknowledge().unwrap();
                request.hidden
            }));

            let deadline = Instant::now() + Duration::from_secs(10);
            let idle = loop {
                if let Some(pipe) = Pipe::client(&id, "apply").unwrap() { break pipe; }
                assert!(Instant::now() < deadline, "SYSTEM did not create the apply pipe");
                std::thread::sleep(Duration::from_millis(10));
            };
            let requester = loop {
                if let Some(pipe) = Pipe::client(&id, "apply").unwrap() { break pipe; }
                assert!(Instant::now() < deadline, "the idle peer held the apply pipe");
                std::thread::sleep(Duration::from_millis(10));
            };
            // Match the real waiter's server-owner checks after connection and
            // before its first byte reaches SYSTEM.
            std::thread::sleep(Duration::from_millis(250));
            requester.send(VISIBLE).unwrap();
            assert_eq!(receiver.join().unwrap().unwrap(), false);
            assert_eq!(requester.receive_client_signal().unwrap(), Some(APPLY_ACCEPTED));
            assert!(started.elapsed() < Duration::from_secs(10), "an idle peer consumed the apply request timeout");
            drop(idle);
        }
    }
}

#[cfg(windows)]
pub use trial::{authorize_trial_start, release_trial_input, report_trial_input_active, report_trial_input_aborted, report_trial_input_confirmed, report_trial_readiness, report_trial_usable, report_trial_window_ready, trial_blocks_input, trial_is_hidden, trial_run_id};

#[cfg(not(windows))]
pub fn machine_layout() -> Result<MachineLayout, String> {
    Err(crate::platform::Unsupported::new(crate::platform::feature::AUTOMATIC_UPDATES).to_string())
}

#[cfg(not(windows))]
pub fn task_present() -> bool {
    false
}

/// Creates the installed updater's protected directory only when the app and
/// its install path are safe for SYSTEM to trust. All authenticated users may
/// read and execute the staged tree; only SYSTEM and administrators can write.
#[cfg(windows)]
pub fn secure_installed_update_dir(instdir: &Path) -> Result<PathBuf, String> {
    let exe = instdir.join(MAIN_EXE);
    let writers = untrusted_writers(&exe)?;
    if !writers.is_empty() {
        return Err(format!("The installed app path is writable by an untrusted account: {}", writers.join("; ")));
    }
    let dir = instdir.join(super::portable_update::UPDATE_DIR);
    win::secure_protected_dir(&dir, SDDL_INSTALLED_UPDATE)?;
    Ok(dir)
}

#[cfg(not(windows))]
pub fn secure_installed_update_dir(_instdir: &Path) -> Result<PathBuf, String> {
    Err(crate::platform::Unsupported::new(crate::platform::feature::AUTOMATIC_UPDATES).to_string())
}

// ── The CLI modes ─────────────────────────────────────────────────────────

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_UNSAFE_FOLDER: i32 = 3;
pub const EXIT_NOT_SYSTEM: i32 = 5;

#[cfg(windows)]
fn write_result(layout: &MachineLayout, result: &RunResult) {
    let _ = super::portable_update::write_json(&layout.result_path(&result.run_id), result);
    let _ = super::portable_update::write_json(&layout.last_result(), result);
}

#[cfg(windows)]
fn settle(layout: &MachineLayout, ids: &[String], outcome: Outcome, version: &str) {
    settle_with_diagnostic(layout, ids, outcome, version, None);
}

#[cfg(windows)]
fn settle_with_diagnostic(
    layout: &MachineLayout,
    ids: &[String],
    outcome: Outcome,
    version: &str,
    diagnostic: Option<String>,
) {
    for id in ids {
        write_result(
            layout,
            &RunResult {
                run_id: id.clone(),
                outcome,
                version: version.to_string(),
                completed_at_ms: now_millis(),
                usable_at_ms: None,
                activation_observed: false,
                trial_process: None,
                diagnostic: diagnostic.clone(),
            },
        );
    }
}

#[cfg(windows)]
fn inbox_names(layout: &MachineLayout) -> Vec<String> {
    fs::read_dir(&layout.inbox)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(windows)]
fn remove_inbox_run(layout: &MachineLayout, id: &str) {
    let _ = fs::remove_file(layout.inbox.join(format!("{id}.exe")));
    let _ = fs::remove_file(layout.inbox.join(format!("{id}.sig")));
}

#[cfg(windows)]
fn remove_inbox_prepare_run(layout: &MachineLayout, id: &str) {
    for suffix in ["zip", "zip.sig", "uninstall.exe", "uninstall.sig", "prepare"] {
        let _ = fs::remove_file(layout.inbox.join(format!("{id}.{suffix}")));
    }
}

/// Inbox entries that are no run's pair and older than two days, and result
/// files older than thirty days, are removed.
#[cfg(windows)]
fn prune(layout: &MachineLayout, pairs: &[String]) {
    let now = SystemTime::now();
    let older_than = |path: &Path, age: Duration| {
        fs::symlink_metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|d| d > age)
    };
    for name in inbox_names(layout) {
        let id = name.split('.').next().unwrap_or("");
        if pairs.iter().any(|p| p == id) {
            continue;
        }
        let path = layout.inbox.join(&name);
        if older_than(&path, Duration::from_secs(2 * 24 * 3600)) {
            let _ = fs::remove_file(&path);
        }
    }
    if let Ok(entries) = fs::read_dir(&layout.results) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|name| name == "estimated-size-retry.json") {
                continue;
            }
            if older_than(&path, Duration::from_secs(30 * 24 * 3600)) {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

#[cfg(windows)]
fn policy_disabled() -> bool {
    crate::commands::machine_policy_set("DisableAutoUpdate")
}

/// `--register-update-task`, run elevated by the installer.
#[cfg(windows)]
pub fn register_cli() -> i32 {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("Cannot resolve this executable: {e}");
            return EXIT_FAILED;
        }
    };
    match untrusted_writers(&exe) {
        Ok(found) if found.is_empty() => {}
        Ok(found) => {
            eprintln!("The update task was not registered: {}", found.join("; "));
            return EXIT_UNSAFE_FOLDER;
        }
        Err(e) => {
            eprintln!("The update task was not registered: {e}");
            return EXIT_FAILED;
        }
    }
    let outcome = machine_layout()
        .and_then(|layout| secure_layout(&layout))
        .and_then(|()| register_task(exe));
    match outcome {
        Ok(()) => EXIT_OK,
        Err(e) => {
            eprintln!("{e}");
            EXIT_FAILED
        }
    }
}

/// `--unregister-update-task`, run elevated by the uninstaller.
#[cfg(windows)]
pub fn unregister_cli() -> i32 {
    let task = unregister_task();
    let folder = machine_layout().and_then(|layout| clean_update_state_for_uninstall(&layout));
    match task.and(folder) {
        Ok(()) => EXIT_OK,
        Err(e) => {
            eprintln!("{e}");
            EXIT_FAILED
        }
    }
}

/// `--system-update` stage 1: runs from the install folder as SYSTEM, copies
/// itself into the private folder and starts that copy, so the install folder
/// holds no running image while the installer replaces it.
#[cfg(windows)]
pub fn stage1() -> i32 {
    if !proc::running_as_system() {
        return EXIT_NOT_SYSTEM;
    }
    let run = || -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let instdir = exe.parent().ok_or("no install folder")?.to_path_buf();
        let layout = machine_layout()?;
        let Some(_maintenance) = MaintenanceLease::shared(&layout.maintenance_lock()) else {
            return Ok(());
        };
        secure_layout(&layout)?;
        let Some(_lock) = MachineLock::take(&layout.stage1_lock()) else {
            return Ok(());
        };
        let prepare_only = !prepare_request_ids(&inbox_names(&layout)).is_empty();
        let recovery_pending = instdir.join(super::portable_update::UPDATE_DIR).join("swap.json").exists()
            || layout.system.join(trial::JOB_RECORD).exists()
            || layout.estimated_size_retry().exists();
        let apply_pending = !apply_request_ids(&inbox_names(&layout)).is_empty();
        if !stage1_should_launch(policy_disabled(), prepare_only, recovery_pending, apply_pending) {
            let pairs = inbox_pairs(&inbox_names(&layout));
            settle_claimed(&layout, &pairs, Outcome::Failed);
            for id in &pairs {
                remove_inbox_run(&layout, id);
            }
            return Ok(());
        }
        cleanup_old_stage2_copies(&layout);
        let run_id = new_run_id();
        let copy = layout.system.join(format!("{STAGE2_EXE}-{run_id}"));
        fs::copy(&exe, &copy).map_err(|e| format!("Cannot copy the update program: {e}"))?;
        let args = vec![
            "--system-update-stage2".to_string(),
            "--instdir".to_string(),
            instdir.display().to_string(),
        ];
        let mut args = args;
        args.push("--stage1-pid".to_string());
        args.push(std::process::id().to_string());
        if prepare_only {
            args.push("--prepare-only".to_string());
        }
        proc::spawn_detached(&copy, &args, &layout.system)
            .map(|_| ())
            .map_err(|e| format!("Cannot start the update program: {e}"))
    };
    match run() {
        Ok(()) => EXIT_OK,
        Err(_) => EXIT_FAILED,
    }
}

#[cfg(windows)]
fn cleanup_old_stage2_copies(layout: &MachineLayout) {
    let Some(images) = proc::process_images() else { return };
    let Ok(entries) = fs::read_dir(&layout.system) else { return };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        if !is_stage2_copy_name(&name) {
            continue;
        }
        let path = entry.path();
        if images.iter().any(|image| {
            image.name.eq_ignore_ascii_case(&name)
                && image.path.as_deref().map_or(true, |running| proc::path_is_within(running, &layout.system))
        }) {
            continue;
        }
        let _ = fs::remove_file(path);
    }
}

/// The version an inbox pair's signature names, read without verifying the
/// signature: a result reports it, and nothing runs on it. Empty when the
/// signature cannot be read or names no installer of this product.
#[cfg(windows)]
fn claimed_version(layout: &MachineLayout, id: &str) -> String {
    let mut text = String::new();
    let read = open_held_file(&layout.inbox.join(format!("{id}.sig")))
        .and_then(|file| file.take(4096).read_to_string(&mut text).map_err(|e| e.to_string()));
    if read.is_err() {
        return String::new();
    }
    verify::signature(&text)
        .ok()
        .and_then(|signature| {
            verify::signed_file_name(&signature).and_then(|name| Artifact::Installer.version_of_signed_name(name))
        })
        .map(|version| version.to_string())
        .unwrap_or_default()
}

/// [`settle`] for pairs that were never verified, each with the version its
/// signature names.
#[cfg(windows)]
fn settle_claimed(layout: &MachineLayout, ids: &[String], outcome: Outcome) {
    for id in ids {
        settle(layout, std::slice::from_ref(id), outcome, &claimed_version(layout, id));
    }
}

/// Copies one inbox pair into the private folder and verifies the copy.
#[cfg(windows)]
fn take_candidate(layout: &MachineLayout, id: &str, key: &minisign_verify::PublicKey) -> Result<Version, String> {
    let mut sig_text = String::new();
    open_held_file(&layout.inbox.join(format!("{id}.sig")))?
        .take(4096)
        .read_to_string(&mut sig_text)
        .map_err(|e| format!("Cannot read the signature: {e}"))?;
    let signature = verify::signature(&sig_text)?;
    let name = verify::signed_file_name(&signature).ok_or("The signature names no file")?;
    let version = Artifact::Installer
        .version_of_signed_name(name)
        .ok_or_else(|| format!("{name} is not an installer of this product"))?;
    let mut source = open_held_file(&layout.inbox.join(format!("{id}.exe")))?;
    let target = layout.verified.join(format!("{id}.exe"));
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map_err(|e| format!("Cannot copy the installer: {e}"))?;
    std::io::copy(&mut (&mut source).take(Artifact::Installer.cap() + 1), &mut out)
        .map_err(|e| format!("Cannot copy the installer: {e}"))?;
    out.flush().and_then(|()| out.sync_all()).map_err(|e| format!("Cannot copy the installer: {e}"))?;
    drop(out);
    if fs::metadata(&target).map(|m| m.len()).unwrap_or(u64::MAX) > Artifact::Installer.cap() {
        return Err("The installer is larger than an update can be".to_string());
    }
    verify::verify_file(&target, &signature, key, &Artifact::Installer.signed_name(version))
        .map_err(|e| e.to_string())?;
    Ok(version)
}

/// The environment entries the installer runs with: its temp folder is the
/// private one, never the inherited one.
pub fn installer_environment(temp: &Path) -> [(&'static str, PathBuf); 2] {
    [("TEMP", temp.to_path_buf()), ("TMP", temp.to_path_buf())]
}

/// Runs the installer inside a kill-on-close job and waits at most
/// `timeout`. On a timeout every process of the job is ended and waited for
/// before this returns, so the temp folder is free and the stage-2 lock is
/// never released while an installer still runs.
#[cfg(windows)]
fn run_installer(installer: &Path, instdir: &Path, temp: &Path, timeout: Duration) -> Result<i32, String> {
    use std::os::windows::process::CommandExt;
    let mut args = installer_arguments(instdir);
    let target = args.pop().unwrap_or_default();
    let mut command = std::process::Command::new(installer);
    command
        .args(&args)
        .raw_arg(target)
        .envs(installer_environment(temp))
        .current_dir(installer.parent().unwrap_or(Path::new(".")))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    watch_in_job(command, timeout)
}

/// Starts `command` in a kill-on-close job and waits at most `timeout` for
/// it. On a timeout, or when the child cannot be watched, every process of the
/// job is ended and waited for. Processes the child left behind end when the
/// job closes.
#[cfg(windows)]
fn watch_in_job(command: std::process::Command, timeout: Duration) -> Result<i32, String> {
    let (mut child, job) = crate::process_job::ProcessJob::spawn(command, 0)
        .map_err(|e| format!("The installer did not start: {e}"))?;
    let deadline = Instant::now() + timeout;
    let failure = loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code().unwrap_or(1)),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(500)),
            Ok(None) => break "The installer did not finish in time".to_string(),
            Err(e) => break format!("The installer could not be watched: {e}"),
        }
    };
    let emptied = job.terminate_and_wait(Duration::from_secs(60));
    if emptied {
        Err(failure)
    } else {
        Err(format!("{failure}, and its processes did not end"))
    }
}

/// `--system-update-stage2`: runs as SYSTEM from the private folder.
#[cfg(windows)]
pub fn stage2(instdir: &Path, prepare_only: bool, stage1_pid: Option<u32>) -> i32 {
    if !proc::running_as_system() {
        return EXIT_NOT_SYSTEM;
    }
    let Ok(layout) = machine_layout() else {
        return EXIT_FAILED;
    };
    let in_private = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .is_some_and(|dir| {
            dir.to_string_lossy().to_lowercase() == layout.system.to_string_lossy().to_lowercase()
        });
    if !in_private || !instdir.join(MAIN_EXE).is_file() {
        return EXIT_USAGE;
    }
    let Some(_maintenance) = MaintenanceLease::shared(&layout.maintenance_lock()) else {
        return EXIT_OK;
    };
    let Some(_lock) = MachineLock::take(&layout.stage2_lock()) else {
        return EXIT_OK;
    };
    if secure_layout(&layout).is_err() {
        return EXIT_FAILED;
    }
    if secure_installed_update_dir(instdir).is_err() {
        return EXIT_FAILED;
    }
    let app_layout = super::portable_update::Layout::new(instdir);
    retry_estimated_size_registration(&layout);
    if app_layout.swap_record.exists() || layout.system.join(trial::JOB_RECORD).exists() {
        if let Some(pid) = stage1_pid {
            if !proc::wait_for_exit(pid, Duration::from_secs(2)) { return EXIT_FAILED; }
        }
        if recover_trial(&layout, &app_layout).is_err() { return EXIT_FAILED; }
    }
    let prepare_ids = prepare_request_ids(&inbox_names(&layout));
    if prepare_only_requested(prepare_only, &prepare_ids) {
        // This branch is a hard one-way boundary: no installer discovery,
        // execution or cleanup runs for a preparation request.
        return stage2_prepare(&layout, instdir, &prepare_ids);
    }
    let apply_ids = apply_request_ids(&inbox_names(&layout));
    if !apply_ids.is_empty() {
        return stage2_apply(&layout, instdir, &apply_ids, stage1_pid);
    }
    let pairs = inbox_pairs(&inbox_names(&layout));
    prune(&layout, &pairs);
    if pairs.is_empty() {
        return EXIT_OK;
    }
    if !legacy_installer_allowed(Version::running()) {
        settle_claimed(&layout, &pairs, Outcome::Failed);
        for id in &pairs {
            remove_inbox_run(&layout, id);
        }
        return EXIT_OK;
    }
    if policy_disabled() {
        settle_claimed(&layout, &pairs, Outcome::Failed);
        for id in &pairs {
            remove_inbox_run(&layout, id);
        }
        return EXIT_OK;
    }
    if renew_private(&layout.verified).is_err() {
        return EXIT_FAILED;
    }
    let key = match super::source::source().and_then(|s| verify::public_key(&s.public_key)) {
        Ok(key) => key,
        Err(_) => {
            settle_claimed(&layout, &pairs, Outcome::Failed);
            return EXIT_FAILED;
        }
    };
    let candidates: Vec<(String, Result<Version, String>)> = pairs
        .iter()
        .map(|id| (id.clone(), take_candidate(&layout, id, &key)))
        .collect();
    let plan = plan_apply(Version::running(), candidates);
    for (id, outcome, version) in &plan.settled {
        settle(&layout, std::slice::from_ref(id), *outcome, version);
        remove_inbox_run(&layout, id);
    }
    if let Some((id, version)) = &plan.install {
        let mut everyone = plan.superseded.clone();
        everyone.push(id.clone());
        // The in-use check runs after every copy is verified, so the installer
        // starts right after the check passes.
        if !proc::wait_until_unused(instdir, &[], Some(MAIN_EXE), Duration::from_secs(120)) {
            settle(&layout, &everyone, Outcome::Deferred, &version.to_string());
            let _ = renew_private(&layout.verified);
            return EXIT_OK;
        }
        let installer = layout.verified.join(format!("{id}.exe"));
        let outcome = match renew_private(&layout.installer_temp)
            .and_then(|()| run_installer(&installer, instdir, &layout.installer_temp, Duration::from_secs(3600)))
        {
            Ok(code) => installer_exit_outcome(code),
            Err(_) => Outcome::Failed,
        };
        let _ = renew_private(&layout.installer_temp);
        settle(&layout, &everyone, outcome, &version.to_string());
        if outcome == Outcome::Deferred {
            let _ = renew_private(&layout.verified);
            return EXIT_OK;
        }
    }
    for id in &pairs {
        remove_inbox_run(&layout, id);
    }
    let _ = renew_private(&layout.verified);
    EXIT_OK
}

#[cfg(windows)]
fn recover_installed_swap(layout: &MachineLayout, instdir: &Path) -> Result<(), String> {
    use super::portable_update::Recovery;
    let app_layout = super::portable_update::Layout::new(instdir);
    let record: Option<super::installed_stage::InstalledStageRecord> = super::portable_update::read_json(&app_layout.staged_record);
    match super::portable_update::recover_installed(&app_layout, None, |_| false) {
        Recovery::Finished(version) => {
            if let Some(record) = record {
                settle(layout, &[record.run_id.clone()], Outcome::Installed, &version);
                let _ = super::portable_update::write_json(&app_layout.last_apply, &LastApply {
                    run_id: record.run_id.clone(), outcome: Outcome::Installed, version: version.clone(),
                    from_version: Some(record.from_version.clone()),
                });
                let _ = fs::remove_file(layout.inbox.join(format!("{}.apply", record.run_id)));
            }
            let _ = fs::remove_dir_all(&app_layout.staged);
            let _ = fs::remove_file(&app_layout.staged_record);
            let _ = fs::remove_dir_all(&app_layout.backup);
            Ok(())
        }
        Recovery::RolledBack(version) => {
            if let Some(record) = record {
                settle(layout, &[record.run_id.clone()], Outcome::Failed, &version);
                let _ = super::portable_update::write_json(&app_layout.last_apply, &LastApply {
                    run_id: record.run_id.clone(), outcome: Outcome::Failed, version: version.clone(),
                    from_version: Some(record.from_version.clone()),
                });
                let _ = fs::remove_file(layout.inbox.join(format!("{}.apply", record.run_id)));
            }
            let _ = fs::remove_dir_all(&app_layout.staged);
            let _ = fs::remove_file(&app_layout.staged_record);
            let _ = fs::remove_dir_all(&app_layout.backup);
            Ok(())
        }
        Recovery::None => Ok(()),
        Recovery::Busy => Err("An installed update recovery is already running".into()),
        Recovery::Incomplete(message) => Err(format!("Installed update recovery is incomplete: {message}")),
    }
}

#[cfg(windows)]
fn recover_trial(layout: &MachineLayout, app_layout: &super::portable_update::Layout) -> Result<(), String> {
    let path = layout.system.join(trial::JOB_RECORD);
    if path.exists() {
        let record = super::portable_update::read_json::<trial::JobRecord>(&path)
            .ok_or("The protected trial transaction cannot be read")?;
        if trial::is_committed(&record) {
            // A durable first-window record is sent only after the UI thread
            // returned to its event loop. The candidate may now be a normal
            // user session, so finalize it while it runs and never close it.
            if record.usable_at_ms.is_some() {
                return finish_trial(layout, app_layout, &record, record.usable_at_ms);
            }
            // Activation was durably observed but there is no proof the client
            // received the release acknowledgment. Preserve the backup while
            // the exact process resolves the bounded client-side pipe wait.
            if record.activation_ready_at_ms.is_some() {
                let exited = trial::wait_for_candidate_exit(&record, TRIAL_STOP_TIMEOUT)
                    .map_err(|error| format!("Cannot resolve the update candidate process: {error}"))?;
                if !exited { return Err("The update candidate is still resolving activation; recovery is deferred".into()); }
                trial::stop_old_job(&record)?;
            } else {
                trial::stop_old_job(&record)?;
            }
            return finish_trial(layout, app_layout, &record, None);
        }
        trial::stop_old_job(&record)?;
    }
    if app_layout.swap_record.exists()
        && !proc::wait_until_unused(&app_layout.root, &[], Some(MAIN_EXE), TRIAL_CLOSE_TIMEOUT) {
        return Err("An installed update process still has the provisional payload open".into());
    }
    recover_installed_swap(layout, &app_layout.root)?;
    let _ = fs::remove_file(app_layout.dir.join(trial::START_RECORD));
    let _ = fs::remove_file(path);
    Ok(())
}

#[cfg(all(windows, not(test)))]
fn update_uninstall_display_version(version: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_SET_VALUE,
        KEY_WOW64_64KEY, REG_SZ,
    };

    let key_name: Vec<u16> = std::ffi::OsStr::new(
        UNINSTALL_KEY,
    ).encode_wide().chain(Some(0)).collect();
    let value_name: Vec<u16> = "DisplayVersion".encode_utf16().chain(Some(0)).collect();
    let value: Vec<u16> = version.encode_utf16().chain(Some(0)).collect();
    let mut key = HKEY::default();
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key_name.as_ptr()),
            None,
            KEY_SET_VALUE | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if opened != ERROR_SUCCESS {
        if opened == ERROR_FILE_NOT_FOUND || opened == ERROR_PATH_NOT_FOUND {
            // Portable/test fixtures do not have the per-machine uninstall
            // registration. The payload update is still valid; normal NSIS
            // installed copies always create this key.
            return Ok(());
        }
        return Err(format!("Cannot open the Spectra PDF uninstall registration: {opened:?}"));
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(value.as_ptr().cast::<u8>(), value.len() * std::mem::size_of::<u16>())
    };
    let written = unsafe { RegSetValueExW(key, PCWSTR(value_name.as_ptr()), None, REG_SZ, Some(bytes)) };
    let closed = unsafe { RegCloseKey(key) };
    if written != ERROR_SUCCESS {
        return Err(format!("Cannot update the installed Spectra PDF version: {written:?}"));
    }
    if closed != ERROR_SUCCESS {
        return Err(format!("Cannot close the Spectra PDF uninstall registration: {closed:?}"));
    }
    Ok(())
}

#[cfg(all(windows, test))]
fn update_uninstall_display_version(_version: &str) -> Result<(), String> {
    // Unit tests run under the developer account, not as SYSTEM. Production
    // updater builds compile and execute the real HKLM registration writer.
    Ok(())
}

#[cfg(all(windows, not(test)))]
fn update_uninstall_estimated_size(size_kib: u32) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_SET_VALUE,
        KEY_WOW64_64KEY, REG_DWORD,
    };

    let key_name: Vec<u16> = std::ffi::OsStr::new(
        UNINSTALL_KEY,
    ).encode_wide().chain(Some(0)).collect();
    let value_name: Vec<u16> = "EstimatedSize".encode_utf16().chain(Some(0)).collect();
    let bytes = size_kib.to_le_bytes();
    let mut key = HKEY::default();
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key_name.as_ptr()),
            None,
            KEY_SET_VALUE | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if opened != ERROR_SUCCESS {
        if opened == ERROR_FILE_NOT_FOUND || opened == ERROR_PATH_NOT_FOUND {
            return Ok(());
        }
        return Err(format!("Cannot open the Spectra PDF uninstall registration: {opened:?}"));
    }
    let written = unsafe { RegSetValueExW(key, PCWSTR(value_name.as_ptr()), None, REG_DWORD, Some(&bytes)) };
    let closed = unsafe { RegCloseKey(key) };
    if written != ERROR_SUCCESS {
        return Err(format!("Cannot update the installed size: {written:?}"));
    }
    if closed != ERROR_SUCCESS {
        return Err(format!("Cannot close the Spectra PDF uninstall registration: {closed:?}"));
    }
    Ok(())
}

#[cfg(all(windows, test))]
fn update_uninstall_estimated_size(_size_kib: u32) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
fn retry_estimated_size_registration(layout: &MachineLayout) {
    let Some(record) = super::portable_update::read_json::<EstimatedSizeRetryRecord>(
        &layout.estimated_size_retry(),
    ) else { return; };
    let Some(version) = Version::parse(&record.version) else {
        eprintln!("[update] installed size retry record has an invalid version");
        return;
    };
    match Version::running().cmp(&version) {
        std::cmp::Ordering::Less => return,
        std::cmp::Ordering::Greater => {
            // A later full or staged update owns the current registration.
            let _ = fs::remove_file(layout.estimated_size_retry());
        }
        std::cmp::Ordering::Equal => match update_uninstall_estimated_size(record.size_kib) {
            Ok(()) => { let _ = fs::remove_file(layout.estimated_size_retry()); }
            Err(error) => eprintln!("[update] installed size registration retry failed: {error}"),
        },
    }
}

#[cfg(windows)]
fn finish_trial(
    layout: &MachineLayout,
    app_layout: &super::portable_update::Layout,
    record: &trial::JobRecord,
    usable_at_ms: Option<u64>,
) -> Result<(), String> {
    if !trial::is_committed(record) { return Err("The update trial did not finish".into()); }
    let stage_record: Option<super::installed_stage::InstalledStageRecord> =
        super::portable_update::read_json(&app_layout.staged_record);
    if app_layout.swap_record.exists() {
        let swap: super::portable_update::SwapRecord = super::portable_update::read_json(&app_layout.swap_record)
            .ok_or("The protected trial swap cannot be read")?;
        if swap.version != record.version || swap.trial_run_id.as_deref() != Some(record.run_id.as_str()) {
            return Err("The protected trial identities disagree".into());
        }
        super::portable_update::finalize_installed_trial(app_layout, &record.run_id)?;
    }
    // Tauri's installer updates this value on every full install. Keep the
    // installed registration in sync so maintenance setup compares the right
    // version after a staged swap. The trial journal remains until this
    // idempotent repair and the terminal result are durable.
    update_uninstall_display_version(&record.version)?;
    if let Some(stage_record) = stage_record.filter(|stage| {
        stage.run_id == record.run_id && stage.version == record.version
    }) {
        if let Some(size_kib) = stage_record.estimated_size_kib {
            let retry = EstimatedSizeRetryRecord { version: record.version.clone(), size_kib };
            match update_uninstall_estimated_size(size_kib) {
                Ok(()) => { let _ = fs::remove_file(layout.estimated_size_retry()); }
                Err(error) => {
                    eprintln!("[update] installed size registration will retry: {error}");
                    if let Err(write_error) = super::portable_update::write_json(&layout.estimated_size_retry(), &retry) {
                        eprintln!("[update] cannot save installed size retry record: {write_error}");
                    }
                }
            }
        }
    }
    super::portable_update::write_json(&app_layout.last_apply, &LastApply {
        run_id: record.run_id.clone(), outcome: Outcome::Installed, version: record.version.clone(),
        from_version: Some(record.from_version.clone()),
    })?;
    let result = RunResult {
        run_id: record.run_id.clone(), outcome: Outcome::Installed, version: record.version.clone(),
        completed_at_ms: now_millis(), usable_at_ms: usable_at_ms.or(record.usable_at_ms),
        activation_observed: record.activation_observed,
        trial_process: record.candidate.clone(),
        diagnostic: None,
    };
    super::portable_update::write_json(&layout.result_path(&record.run_id), &result)?;
    let _ = super::portable_update::write_json(&layout.last_result(), &result);
    let _ = fs::remove_file(layout.inbox.join(format!("{}.apply", record.run_id)));
    // If the commit is durable but no first-window signal arrived, retain the
    // exact candidate grant while that process is still alive. This closes the
    // race where cleanup could remove the candidate's only user-readable proof
    // before its activation callback checks it after an ambiguous pipe write.
    let preserve_candidate_grant = usable_at_ms.is_none() && record.usable_at_ms.is_none()
        && record.candidate.as_ref().is_some_and(|identity|
            trial::observe_candidate_identity(identity).is_some());
    if !preserve_candidate_grant {
        let _ = fs::remove_file(app_layout.dir.join(trial::START_RECORD));
    }
    let _ = fs::remove_dir_all(&app_layout.staged);
    let _ = fs::remove_file(&app_layout.staged_record);
    let _ = fs::remove_dir_all(&app_layout.backup);
    fs::remove_file(layout.system.join(trial::JOB_RECORD)).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(windows)]
fn stage2_apply(layout: &MachineLayout, instdir: &Path, ids: &[String], stage1_pid: Option<u32>) -> i32 {
    if policy_disabled() {
        settle(layout, ids, Outcome::Deferred, "");
        for id in ids {
            let _ = fs::remove_file(layout.inbox.join(format!("{id}.apply")));
        }
        return EXIT_OK;
    }
    for id in ids {
        let request_path = layout.inbox.join(format!("{id}.apply"));
        let outcome = (|| -> Result<(Outcome, String), String> {
            let request_file = open_held_file(&request_path)?;
            let mut bytes = Vec::new();
            request_file.take(4097).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            if bytes.len() > 4096 { return Err("Apply request is too large".into()); }
            let request: ApplyRequest = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            let version = Version::parse(&request.version).ok_or("Invalid apply version")?;
            if request.run_id != *id || !is_run_id(id) || version <= Version::running() {
                return Err("Apply request identifiers are invalid".into());
            }
            let update_dir = secure_installed_update_dir(instdir)?;
            let stage_layout = super::portable_update::Layout::new(instdir);
            if !dunce::canonicalize(&update_dir).ok().zip(dunce::canonicalize(&stage_layout.dir).ok())
                .is_some_and(|(a,b)| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())) {
                return Err("Installed update folder changed".into());
            }
            let record: super::installed_stage::InstalledStageRecord = super::portable_update::read_json(&stage_layout.staged_record).ok_or("Prepared stage record is missing")?;
            if record.run_id != *id || record.version != version.to_string() || record.from_version != Version::running().to_string() {
                return Err("Prepared stage does not match the apply request".into());
            }
            // SYSTEM created the stage and its inherited ACL denies writes to
            // standard users. Preparation already verified every signed byte;
            // avoid another 17k-file scan after Restart is clicked.
            if !stage_layout.staged.join(MAIN_EXE).is_file() {
                return Err("Prepared executable is missing".into());
            }
            let user = match trial::receive_request(id, &request.requester) {
                Ok(user) => user,
                Err(error) => {
                    eprintln!("[update] apply request was not authenticated: {error}");
                    return Ok((Outcome::Deferred, version.to_string()));
                }
            };
            if policy_disabled() {
                return Ok((Outcome::Deferred, version.to_string()));
            }
            let mut transaction = trial::JobRecord {
                run_id: id.clone(), version: version.to_string(), from_version: record.from_version,
                job_id: new_run_id(), phase: trial::Phase::Starting, candidate: None,
                usable_at_ms: None, activation_ready_at_ms: None, activation_observed: false,
            };
            let job = trial::create_job(&transaction.job_id)?;
            let transaction_path = layout.system.join(trial::JOB_RECORD);
            trial::write_job_record(&transaction_path, &transaction)?;
            super::portable_update::renew_backup(&stage_layout).map_err(|e| e.to_string())?;
            if user.acknowledge().is_err() {
                let _ = fs::remove_file(&transaction_path);
                return Ok((Outcome::Deferred, version.to_string()));
            }
            match super::portable_update::swap_installed_provisionally_with_admission(
                &stage_layout,
                &version.to_string(),
                id,
                std::process::id(),
                proc::creation_time(std::process::id()).unwrap_or(0),
                || {
                    if let Some(pid) = stage1_pid {
                        if !proc::wait_for_exit(pid, Duration::from_secs(2)) {
                            return Err("The SYSTEM launch process did not exit in time".to_string());
                        }
                    }
                    match proc::processes_using(instdir, &[], Some(MAIN_EXE)) {
                        Some(users) if users.is_empty() => Ok(()),
                        Some(_) => Err("Another Spectra PDF process is using the install folder".to_string()),
                        None => Err("The install folder processes could not be checked".to_string()),
                    }
                },
                || Ok(()),
            ) {
                Ok(()) => {}
                Err(super::portable_update::SwapError::Deferred(_)) => {
                    fs::remove_file(&transaction_path).map_err(|e| e.to_string())?;
                    return Ok((Outcome::Deferred, version.to_string()));
                }
                Err(error) => return Err(format!("Installed update swap failed: {error}")),
            }
            let usable_at_ms = match trial::run_candidate(&stage_layout, &user, &job, &transaction_path, &mut transaction) {
                Ok(TrialResult::Activated(usable_at_ms)) => usable_at_ms,
                Ok(TrialResult::HiddenPassed) => None,
                Ok(TrialResult::Aborted) => {
                    recover_trial(layout, &stage_layout)?;
                    return Ok((Outcome::Failed, version.to_string()));
                }
                Err(error) => {
                    eprintln!("[update] installed trial failed: {error}");
                    if trial::is_committed(&transaction) {
                        // A durable visible activation is irreversible from
                        // the user's point of view. Finish bookkeeping without
                        // killing a candidate that may already accept input.
                        finish_trial(layout, &stage_layout, &transaction, None)?;
                        return Ok((Outcome::Installed, version.to_string()));
                    }
                    if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT) {
                        return Err("The failed update trial process group has not exited".into());
                    }
                    recover_trial(layout, &stage_layout)?;
                    return Ok((Outcome::Failed, version.to_string()));
                }
            };
            finish_trial(layout, &stage_layout, &transaction, usable_at_ms)?;
            Ok((Outcome::Installed, version.to_string()))
        })();
        if outcome.as_ref().is_ok_and(|(result, _)| *result == Outcome::Installed) { continue; }
        let app_layout = super::portable_update::Layout::new(instdir);
        if app_layout.swap_record.exists() { return EXIT_FAILED; }
        let transaction_path = layout.system.join(trial::JOB_RECORD);
        if transaction_path.exists() {
            let Some(transaction) = super::portable_update::read_json::<trial::JobRecord>(&transaction_path) else { return EXIT_FAILED; };
            if trial::is_committed(&transaction) {
                // Once Usable is durable, a termination retry is recovery of a
                // committed install, never a reason to publish Failed over
                // the Installed result produced by finish_trial.
                if recover_trial(layout, &app_layout).is_err() { return EXIT_FAILED; }
                continue;
            }
            if recover_trial(layout, &app_layout).is_err() { return EXIT_FAILED; }
        }
        let staged_record: Option<super::installed_stage::InstalledStageRecord> = super::portable_update::read_json(
            &app_layout.staged_record,
        );
        // Before a pipe requester is authenticated, a malformed or forged
        // marker must not destroy the SYSTEM-protected Ready stage. Defer it
        // and let a later legitimate app exit create a fresh attempt.
        let (result, version) = outcome.unwrap_or_else(|_| (
            if staged_record.as_ref().is_some_and(|record| record.run_id == *id) { Outcome::Deferred } else { Outcome::Failed },
            staged_record.as_ref().filter(|record| record.run_id == *id).map(|record| record.version.clone()).unwrap_or_default(),
        ));
        settle(layout, std::slice::from_ref(id), result, &version);
        let reported_version = if version.is_empty() {
            staged_record.as_ref().filter(|record| record.run_id == *id).map(|record| record.version.clone()).unwrap_or_default()
        } else { version.clone() };
        if !reported_version.is_empty() {
            let app_layout = super::portable_update::Layout::new(instdir);
            let _ = super::portable_update::write_json(&app_layout.last_apply, &LastApply {
                run_id: id.clone(), outcome: result, version: reported_version,
                from_version: staged_record.as_ref().filter(|record| record.run_id == *id).map(|record| record.from_version.clone()),
            });
            let matches_request = staged_record.as_ref().is_some_and(|record| record.run_id == *id);
            if matches_request && result != Outcome::Deferred && !app_layout.swap_record.exists() {
                let _ = fs::remove_dir_all(&app_layout.staged);
                let _ = fs::remove_file(&app_layout.staged_record);
                let _ = fs::remove_dir_all(&app_layout.backup);
            }
        }
        // Each attempt marker is one-shot. A deferred stage remains Ready and
        // receives a fresh marker only after a later authorized app exit.
        let _ = fs::remove_file(request_path);
    }
    EXIT_OK
}

#[cfg(windows)]
fn read_prepare_request(layout: &MachineLayout, id: &str) -> Result<PrepareRequest, String> {
    let path = layout.inbox.join(format!("{id}.prepare"));
    let file = open_held_file(&path)?;
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes).map_err(|e| format!("Cannot read the prepare request: {e}"))?;
    if bytes.len() > 4096 {
        return Err("The prepare request is too large".to_string());
    }
    let request: PrepareRequest = serde_json::from_slice(&bytes).map_err(|e| format!("Cannot read the prepare request: {e}"))?;
    if request.run_id != id || !is_run_id(&request.run_id) || Version::parse(&request.version).is_none() {
        return Err("The prepare request has invalid identifiers".to_string());
    }
    Ok(request)
}

#[cfg(windows)]
fn copy_prepare_asset(
    layout: &MachineLayout,
    id: &str,
    extension: &str,
    signature_extension: &str,
    artifact: Artifact,
    version: Version,
    key: &minisign_verify::PublicKey,
) -> Result<(PathBuf, String), String> {
    let source_path = layout.inbox.join(format!("{id}.{extension}"));
    let signature_path = layout.inbox.join(format!("{id}.{signature_extension}"));
    let signature_file = open_held_file(&signature_path)?;
    let mut signature_text = String::new();
    signature_file
        .take(4097)
        .read_to_string(&mut signature_text)
        .map_err(|e| format!("Cannot read the update signature: {e}"))?;
    if signature_text.len() > 4096 {
        return Err("The update signature is too large".to_string());
    }
    let signature = verify::signature(&signature_text)?;
    if verify::signed_file_name(&signature) != Some(artifact.signed_name(version).as_str()) {
        return Err("The update signature names a different asset or version".to_string());
    }

    let mut source = open_held_file(&source_path)?;
    let length = source.metadata().map_err(|e| format!("Cannot inspect the update asset: {e}"))?.len();
    if length > artifact.cap() {
        return Err("The update asset is larger than an update can be".to_string());
    }
    let destination = layout.verified.join(format!("{id}.{extension}"));
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&destination)
        .map_err(|e| format!("Cannot copy the update asset: {e}"))?;
    let copied = std::io::copy(&mut (&mut source).take(artifact.cap() + 1), &mut output)
        .map_err(|e| format!("Cannot copy the update asset: {e}"))?;
    output.flush().and_then(|()| output.sync_all()).map_err(|e| format!("Cannot flush the update asset: {e}"))?;
    drop(output);
    if copied != length {
        let _ = fs::remove_file(&destination);
        return Err("The update asset changed while it was copied".to_string());
    }
    verify::verify_file(&destination, &signature, key, &artifact.signed_name(version)).map_err(|e| e.to_string())?;
    Ok((destination, signature_text))
}

#[cfg(windows)]
fn stage2_prepare(layout: &MachineLayout, instdir: &Path, ids: &[String]) -> i32 {
    if ids.is_empty() {
        return EXIT_OK;
    }
    if policy_disabled() {
        for id in ids {
            let version = read_prepare_request(layout, id).map(|r| r.version).unwrap_or_default();
            settle(layout, std::slice::from_ref(id), Outcome::Failed, &version);
            remove_inbox_prepare_run(layout, id);
        }
        return EXIT_OK;
    }
    let key = match super::source::source().and_then(|s| verify::public_key(&s.public_key)) {
        Ok(key) => key,
        Err(_) => {
            for id in ids {
                settle(layout, std::slice::from_ref(id), Outcome::Failed, "");
                remove_inbox_prepare_run(layout, id);
            }
            return EXIT_FAILED;
        }
    };
    let stage_layout = super::portable_update::Layout::new(instdir);
    if !stage_layout.swap_record.exists() {
        // Extraction is not published until the staged record is written.
        // With the SYSTEM lock held and no swap active, any remaining staging
        // directory is from an interrupted preparation and can be retried.
        let _ = fs::remove_dir_all(&stage_layout.staging);
    }
    if !stage_layout.swap_record.exists() && stage_layout.staged_record.exists() {
        let record: Option<super::installed_stage::InstalledStageRecord> = super::portable_update::read_json(&stage_layout.staged_record);
        if record.is_none() || !stage_layout.staged.join(MAIN_EXE).is_file() {
            let _ = fs::remove_dir_all(&stage_layout.staged);
            let _ = fs::remove_file(&stage_layout.staged_record);
        }
    } else if !stage_layout.swap_record.exists() {
        let _ = fs::remove_dir_all(&stage_layout.staged);
    }
    for id in ids {
        let request = match read_prepare_request(layout, id) {
            Ok(request) => request,
            Err(_) => {
                settle(layout, std::slice::from_ref(id), Outcome::Failed, "");
                remove_inbox_prepare_run(layout, id);
                continue;
            }
        };
        let version = Version::parse(&request.version).expect("validated above");
        if version <= Version::running() || stage_layout.swap_record.exists() {
            settle(layout, std::slice::from_ref(id), Outcome::Failed, &request.version);
            remove_inbox_prepare_run(layout, id);
            continue;
        }
        if let Some(record) = super::portable_update::read_json::<super::installed_stage::InstalledStageRecord>(&stage_layout.staged_record) {
            let staged_version = Version::parse(&record.version);
            let valid = record.from_version == Version::running().to_string()
                && staged_version.is_some_and(|staged_version| {
                    super::installed_stage::validate_signed_install_tree(&stage_layout.staged, staged_version, &key).is_ok()
                });
            match staged_version.map(|staged_version| {
                prepared_stage_reuse(valid, &record.run_id, staged_version, id, version)
            }) {
                Some(PreparedStageReuse::ExactMatch) => {
                    settle(layout, std::slice::from_ref(id), Outcome::Prepared, &request.version);
                    remove_inbox_prepare_run(layout, id);
                    continue;
                }
                Some(PreparedStageReuse::Preserve) => {
                    settle(layout, std::slice::from_ref(id), Outcome::Failed, &request.version);
                    remove_inbox_prepare_run(layout, id);
                    continue;
                }
                Some(PreparedStageReuse::Replace) | None => {
                    // A verified older stage can be superseded by this newer
                    // offer. An invalid stage cannot be reused and must not
                    // block retry.
                }
            }
            let _ = fs::remove_dir_all(&stage_layout.staged);
            let _ = fs::remove_file(&stage_layout.staged_record);
        }

        let outcome = (|| -> Result<(), String> {
            let update_dir = secure_installed_update_dir(instdir)?;
            let (archive, archive_signature) = copy_prepare_asset(
                layout, id, "zip", "zip.sig", Artifact::Portable, version, &key,
            )?;
            let (uninstaller, uninstaller_signature) = copy_prepare_asset(
                layout, id, "uninstall.exe", "uninstall.sig", Artifact::Uninstaller, version, &key,
            )?;
            let same_dir = dunce::canonicalize(&update_dir)
                .ok()
                .zip(dunce::canonicalize(&stage_layout.dir).ok())
                .is_some_and(|(a, b)| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()));
            if !same_dir {
                return Err("The installed update folder changed during preparation".to_string());
            }
            super::installed_stage::prepare_package(
                instdir,
                &stage_layout,
                Version::running(),
                version,
                id,
                &archive,
                &archive_signature,
                &uninstaller,
                &uninstaller_signature,
                &key,
                request.automatic,
                |plan| super::admit_space(instdir, plan.total),
                |stage, version| super::installed_stage::run_stage_check(stage, version, Duration::from_secs(120)),
            )?;
            Ok(())
        })();
        let (result, diagnostic) = match outcome {
            Ok(()) => (Outcome::Prepared, None),
            Err(error) => (Outcome::Failed, bounded_prepare_diagnostic(&error)),
        };
        settle_with_diagnostic(layout, std::slice::from_ref(id), result, &request.version, diagnostic);
        remove_inbox_prepare_run(layout, id);
        let _ = fs::remove_file(layout.verified.join(format!("{id}.zip")));
        let _ = fs::remove_file(layout.verified.join(format!("{id}.uninstall.exe")));
    }
    EXIT_OK
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreparedStageReuse {
    ExactMatch,
    Preserve,
    Replace,
}

fn prepared_stage_reuse(
    valid: bool,
    staged_run_id: &str,
    staged_version: Version,
    request_id: &str,
    request_version: Version,
) -> PreparedStageReuse {
    if !valid {
        return PreparedStageReuse::Replace;
    }
    if staged_version == request_version && staged_run_id == request_id {
        return PreparedStageReuse::ExactMatch;
    }
    // Preserve every valid stage until it is applied. A newer candidate is
    // retried after the retained stage has completed, so failed preparation
    // can never erase an update that was already Ready.
    PreparedStageReuse::Preserve
}

/// The arguments of `--await-update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitArgs {
    pub run_id: String,
    pub parent: u32,
    pub instdir: PathBuf,
    pub staged: PathBuf,
    pub version: String,
    pub state_dir: PathBuf,
    pub relaunch: bool,
    pub prepared_stage: bool,
    pub restart_requested_at_ms: u64,
}

impl AwaitArgs {
    pub fn to_args(&self) -> Vec<String> {
        let mut args = vec![
            "--await-update".to_string(),
            "--run-id".to_string(),
            self.run_id.clone(),
            "--parent".to_string(),
            self.parent.to_string(),
            "--instdir".to_string(),
            self.instdir.display().to_string(),
            "--staged".to_string(),
            self.staged.display().to_string(),
            "--version".to_string(),
            self.version.clone(),
            "--state-dir".to_string(),
            self.state_dir.display().to_string(),
        ];
        if self.relaunch {
            args.push("--relaunch".to_string());
        }
        if self.prepared_stage { args.push("--prepared-stage".to_string()); }
        if self.restart_requested_at_ms != 0 {
            args.extend(["--restart-requested-at-ms".to_string(), self.restart_requested_at_ms.to_string()]);
        }
        args
    }

    pub fn parse(args: &[String]) -> Option<Self> {
        let flags = super::cli::Flags::parse(args)?;
        let run_id = flags.value("--run-id")?.to_string();
        if !is_run_id(&run_id) {
            return None;
        }
        Some(AwaitArgs {
            run_id,
            parent: flags.value("--parent")?.parse().ok()?,
            instdir: PathBuf::from(flags.value("--instdir")?),
            staged: PathBuf::from(flags.value("--staged")?),
            version: Version::parse(flags.value("--version")?)?.to_string(),
            state_dir: PathBuf::from(flags.value("--state-dir")?),
            relaunch: flags.has("--relaunch"),
            prepared_stage: flags.has("--prepared-stage"),
            restart_requested_at_ms: flags.value("--restart-requested-at-ms").and_then(|text| text.parse().ok()).unwrap_or(0),
        })
    }
}

/// What the waiter records for the next start of the app.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastApply {
    pub run_id: String,
    pub outcome: Outcome,
    pub version: String,
    #[serde(default)]
    pub from_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrialMeasurement {
    pub run_id: String,
    pub version: String,
    pub restart_requested_at_ms: u64,
    pub first_usable_at_ms: Option<u64>,
    pub completed_at_ms: u64,
    pub elapsed_ms: Option<u64>,
    pub outcome: Outcome,
    pub within_five_second_target: bool,
}

fn trial_measurement(
    run_id: &str, version: &str, restart_requested_at_ms: u64, first_usable_at_ms: Option<u64>,
    completed_at_ms: u64, outcome: Outcome,
) -> TrialMeasurement {
    let elapsed_ms = first_usable_at_ms.and_then(|usable| usable.checked_sub(restart_requested_at_ms));
    TrialMeasurement {
        run_id: run_id.to_string(),
        version: version.to_string(),
        restart_requested_at_ms,
        first_usable_at_ms,
        completed_at_ms,
        elapsed_ms,
        outcome,
        within_five_second_target: outcome == Outcome::Installed && first_usable_at_ms.is_some()
            && elapsed_ms.is_some_and(|ms| ms <= 5_000),
    }
}

pub const LAST_APPLY_FILE: &str = "last-apply.json";
pub const PENDING_RUN_FILE: &str = "pending-run.json";
pub const FAILED_FILE: &str = "failed-update.json";

#[cfg(windows)]
pub(super) fn stage2_running() -> bool {
    let layout = machine_layout();
    let Some(layout) = layout.ok() else { return true };
    proc::process_images()
        .map(|images| {
            images.iter().any(|process| {
                is_stage2_copy_name(&process.name)
                    && process.path.as_deref().map_or(true, |path| proc::path_is_within(path, &layout.system))
            })
        })
        .unwrap_or(true)
}

fn is_stage2_copy_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let prefix = STAGE2_EXE.to_ascii_lowercase();
    name == prefix || name.strip_prefix(&prefix).is_some_and(|suffix| suffix.starts_with('-'))
}

#[cfg(windows)]
pub(crate) fn await_task_result(layout: &MachineLayout, run_id: &str, since_ms: u64) -> Option<RunResult> {
    let started = Instant::now();
    let path = layout.result_path(run_id);
    let mut idle_since: Option<Instant> = None;
    while started.elapsed() < Duration::from_secs(90 * 60) {
        if let Some(result) = fresh_result(&path, since_ms) {
            return Some(result);
        }
        if started.elapsed() > Duration::from_secs(20) && !stage2_running() {
            let since = *idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_secs(10) {
                return Some(fresh_result(&path, since_ms).unwrap_or_else(|| failed_run_result(run_id)));
            }
        } else {
            idle_since = None;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Some(failed_run_result(run_id))
}

#[cfg(windows)]
fn failed_run_result(run_id: &str) -> RunResult {
    RunResult {
        run_id: run_id.to_string(),
        outcome: Outcome::Failed,
        version: String::new(),
        completed_at_ms: 0,
        usable_at_ms: None,
        activation_observed: false,
        trial_process: None,
        diagnostic: None,
    }
}

#[cfg(windows)]
enum PreparedWait {
    Finished(RunResult, Option<trial::CandidateObserver>),
    TimedOut(Option<trial::CandidateObserver>),
}

#[cfg(windows)]
fn await_prepared_trial(
    layout: &MachineLayout,
    args: &AwaitArgs,
    since_ms: u64,
) -> PreparedWait {
    // Includes a retry after coordinator loss plus each bounded wait in the
    // stage-2 trial. The app should not be abandoned while recovery still owns
    // a provisional swap.
    let deadline = Instant::now() + Duration::from_secs(180);
    let path = layout.result_path(&args.run_id);
    let mut next_task_start = Instant::now();
    let mut connection = None;
    let mut candidate_observer = None;
    let mut watch_ready_sent = false;
    loop {
        if candidate_observer.is_none() {
            candidate_observer = trial::observe_candidate(&args.instdir, &args.run_id, &args.version);
        }
        if !watch_ready_sent && candidate_observer.is_some() {
            if let Some(pipe) = connection.as_ref() {
                if trial::acknowledge_candidate_watch(pipe).is_ok() {
                    watch_ready_sent = true;
                } else {
                    connection = None;
                }
            }
        }
        if let Some(result) = fresh_result(&path, since_ms) {
            if result.outcome != Outcome::Prepared {
                let candidate_observer = candidate_observer.filter(|observer| {
                    result.trial_process.as_ref().is_some_and(|identity| observer.matches(identity))
                });
                return PreparedWait::Finished(result, candidate_observer);
            }
        }
        if connection.as_ref().is_some_and(|pipe: &trial::Pipe| pipe.receive_client_signal().is_err()) {
            connection = None;
        }
        if connection.is_none() {
            connection = trial::request(&args.run_id, args.relaunch).ok().flatten();
        }
        if Instant::now() >= next_task_start && (connection.is_none() || !stage2_running()) {
            // A duplicate or transient Task Scheduler error must not abandon
            // a live coordinator or an unresolved protected swap. Retry and
            // let the transaction/result decide whether relaunch is safe.
            let _ = run_task();
            next_task_start = Instant::now() + Duration::from_secs(1);
        }
        let recovery_pending = layout.system.join(trial::JOB_RECORD).exists()
            || super::portable_update::Layout::new(&args.instdir).swap_record.exists();
        if Instant::now() >= deadline {
            if recovery_pending || stage2_running() {
                // Keep recovery with the SYSTEM task. The user-session waiter
                // must retain the candidate disposition until it knows whether
                // relaunch is still wanted; starting the GUI here can undo a
                // normal Quit or abandon a live candidate observer.
                let _ = run_task();
            }
            return PreparedWait::TimedOut(candidate_observer);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// The elevation-prompt path for a machine whose task is missing: the staged
/// pair is copied into this account's own folder, verified there, and run
/// through the prompt.
#[cfg(windows)]
fn apply_through_prompt(args: &AwaitArgs) -> Outcome {
    let run = || -> Result<Outcome, String> {
        let version = Version::parse(&args.version).ok_or("bad version")?;
        if version <= Version::running() {
            return Err("The staged version is not newer".to_string());
        }
        let dir = args.state_dir.join("fallback");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let installer = dir.join(format!("{}.exe", args.run_id));
        let mut sig_text = String::new();
        fs::File::open(args.staged.with_extension("sig"))
            .map_err(|e| format!("Cannot read the signature: {e}"))?
            .take(4096)
            .read_to_string(&mut sig_text)
            .map_err(|e| format!("Cannot read the signature: {e}"))?;
        let signature = verify::signature(&sig_text)?;
        let key = verify::public_key(&super::source::source()?.public_key)?;
        let held = hold_verified_copy(
            &args.staged,
            &installer,
            &signature,
            &key,
            &Artifact::Installer.signed_name(version),
        )?;
        if !proc::wait_until_unused(&args.instdir, &[], Some(MAIN_EXE), Duration::from_secs(60)) {
            return Ok(Outcome::Deferred);
        }
        let code = run_elevated(&installer, &args.instdir, Duration::from_secs(3600));
        drop(held);
        let code = code?;
        let _ = fs::remove_dir_all(&dir);
        Ok(installer_exit_outcome(code as i32))
    };
    run().unwrap_or(Outcome::Failed)
}

#[cfg(windows)]
fn handoff_to_startup_recovery(instdir: &Path) -> i32 {
    match proc::spawn_detached(&instdir.join(MAIN_EXE), &[], instdir) {
        Ok(_) => EXIT_OK,
        Err(error) => {
            eprintln!("[update] cannot start installed swap recovery: {error}");
            use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
            use windows::core::w;
            unsafe {
                MessageBoxW(None,
                    w!("Spectra PDF could not finish update recovery. Start Spectra PDF again to retry."),
                    w!("Spectra PDF update recovery"), MB_ICONERROR | MB_OK);
            }
            EXIT_FAILED
        }
    }
}

#[cfg(windows)]
fn refresh_waiter_result(
    layout: Option<&MachineLayout>,
    run_id: &str,
    since_ms: u64,
    terminal: &mut Option<RunResult>,
    outcome: &mut Outcome,
) {
    let Some(layout) = layout else { return };
    let Some(result) = fresh_result(&layout.result_path(run_id), since_ms) else { return };
    if is_terminal_result_for_run(&result, run_id) {
        *outcome = result.outcome;
        *terminal = Some(result);
    }
}

#[cfg(windows)]
fn record_waiter_result(args: &AwaitArgs, outcome: Outcome, terminal: Option<&RunResult>) {
    let _ = super::portable_update::write_json(
        &args.state_dir.join(LAST_APPLY_FILE),
        &LastApply {
            run_id: args.run_id.clone(), outcome, version: args.version.clone(), from_version: None,
        },
    );
    if args.restart_requested_at_ms != 0 {
        let usable_at = terminal.and_then(|result| result.usable_at_ms);
        let measurement = trial_measurement(
            &args.run_id, &args.version, args.restart_requested_at_ms,
            usable_at, trial_clock_ms(), outcome,
        );
        let path = args.state_dir.join(format!(
            "update-trial-{}-{}.json", args.run_id, args.restart_requested_at_ms,
        ));
        let _ = super::portable_update::write_json(&path, &measurement);
    }
}

/// `--await-update`: runs in the user's session from a copy outside the
/// install folder. Waits for the app to exit, starts the task (or the prompt
/// path), waits for the outcome, records it and relaunches when asked.
#[cfg(windows)]
pub fn await_update(args: &AwaitArgs) -> i32 {
    let parent_exited = proc::wait_for_exit(args.parent, Duration::from_secs(600));
    let layout = machine_layout().ok();
    let in_inbox = layout.as_ref().is_some_and(|layout| proc::path_is_within(&args.staged, &layout.inbox));
    let since_ms = now_millis();
    let mut terminal = None;
    let mut candidate_observer = None;
    let mut outcome = if !parent_exited {
        Outcome::Failed
    } else if let (true, Some(layout)) = (in_inbox, layout.as_ref()) {
        if args.prepared_stage {
            match await_prepared_trial(layout, args, since_ms) {
                PreparedWait::Finished(result, observer) => {
                    terminal = Some(result);
                    candidate_observer = observer;
                }
                PreparedWait::TimedOut(observer) => candidate_observer = observer,
            }
            terminal.as_ref().map_or(Outcome::Failed, |result| result.outcome)
        } else if run_task().is_ok() {
            await_task_result(layout, &args.run_id, since_ms)
                .map(|result| result.outcome)
                .unwrap_or(Outcome::Failed)
        } else if waiter_uses_legacy_fallback(args.prepared_stage, Version::running()) {
            apply_through_prompt(args)
        } else {
            Outcome::Failed
        }
    } else if waiter_uses_legacy_fallback(args.prepared_stage, Version::running()) {
        apply_through_prompt(args)
    } else {
        Outcome::Failed
    };
    record_waiter_result(args, outcome, terminal.as_ref());
    if candidate_observer.is_none() {
        candidate_observer = terminal.as_ref().and_then(|result| result.trial_process.as_ref())
            .and_then(trial::observe_candidate_identity);
    }
    let mut candidate_state = candidate_observer.as_ref().map(trial::CandidateObserver::state)
        .unwrap_or(CandidateState::Unknown);
    if args.relaunch && candidate_state == CandidateState::Live {
        if let Some(observer) = candidate_observer.as_ref() {
            candidate_state = observer.wait_for_exit(Duration::from_secs(30));
            if candidate_state == CandidateState::Live
                && super::portable_update::Layout::new(&args.instdir).swap_record.exists() {
                // Recover a coordinator that died after starting the GUI trial.
                // SYSTEM can finalize durable UI-ready evidence while the app
                // remains open, or roll back a pre-activation candidate. If
                // activation is ambiguous, recovery preserves the backup and
                // defers rather than closing a window that may accept input.
                let _ = run_task();
                candidate_state = observer.wait_for_exit(TRIAL_CLOSE_TIMEOUT);
            }
            if candidate_state == CandidateState::Live {
                // The GUI remains the user's app. Do not retain a hidden waiter
                // indefinitely or start a second instance under it; a later
                // launch will retry any unresolved SYSTEM recovery.
                return EXIT_OK;
            }
        }
    }
    // A trial may finish after the initial bounded wait. Re-read its exact
    // run result after the observed candidate exits before classifying that
    // exit; code 0 after activation means the user intentionally closed it.
    refresh_waiter_result(layout.as_ref(), &args.run_id, since_ms, &mut terminal, &mut outcome);
    record_waiter_result(args, outcome, terminal.as_ref());
    let mut activation_observed = terminal.as_ref().is_some_and(|result| result.activation_observed);
    let mut clean_candidate_exit = activation_observed && candidate_state == CandidateState::Exited(0);
    let mut recovery_timed_out = false;
    if args.relaunch && !clean_candidate_exit && !matches!(candidate_state, CandidateState::Live) {
        let app_layout = super::portable_update::Layout::new(&args.instdir);
        let recovery_deadline = Instant::now() + Duration::from_secs(35);
        let mut next_recovery_start = Instant::now();
        loop {
            refresh_waiter_result(layout.as_ref(), &args.run_id, since_ms, &mut terminal, &mut outcome);
            activation_observed = terminal.as_ref().is_some_and(|result| result.activation_observed);
            clean_candidate_exit = activation_observed && candidate_state == CandidateState::Exited(0);
            if clean_candidate_exit { break; }
            let coordinator_active = stage2_running();
            let swap_pending = app_layout.swap_record.exists();
            if !coordinator_active && !swap_pending {
                // Recheck both pieces of state before leaving recovery mode.
                if !stage2_running() && !app_layout.swap_record.exists() { break; }
                continue;
            }
            if Instant::now() >= recovery_deadline {
                recovery_timed_out = true;
                break;
            }
            if !coordinator_active && swap_pending && Instant::now() >= next_recovery_start {
                let _ = run_task();
                next_recovery_start = Instant::now() + Duration::from_secs(1);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    refresh_waiter_result(layout.as_ref(), &args.run_id, since_ms, &mut terminal, &mut outcome);
    record_waiter_result(args, outcome, terminal.as_ref());
    activation_observed = terminal.as_ref().is_some_and(|result| result.activation_observed);
    clean_candidate_exit = activation_observed && candidate_state == CandidateState::Exited(0);
    if args.relaunch && recovery_timed_out && !clean_candidate_exit {
        return handoff_to_startup_recovery(&args.instdir);
    }
    let swap_pending = super::portable_update::Layout::new(&args.instdir).swap_record.exists();
    let current_attempt = terminal.as_ref().is_none_or(|result| result.run_id == args.run_id);
    if parent_exited && args.relaunch && clean_candidate_exit {
        if swap_pending { let _ = run_task(); }
        return EXIT_OK;
    }
    if parent_exited && waiter_should_relaunch(
        args.relaunch, activation_observed, candidate_state, swap_pending,
    ) && current_attempt {
        let _ = proc::spawn_detached(&args.instdir.join(MAIN_EXE), &[], &args.instdir);
    } else if parent_exited && args.relaunch
        && super::portable_update::Layout::new(&args.instdir).swap_record.exists() {
        return handoff_to_startup_recovery(&args.instdir);
    } else if parent_exited && super::portable_update::Layout::new(&args.instdir).swap_record.exists() {
        // A non-relaunching update still needs SYSTEM to finish recovery, but
        // must not start a new GUI after the user chose Quit.
        let _ = run_task();
    }
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_source_uses_an_isolated_system_task_and_machine_data_root() {
        #[cfg(feature = "update-test-source")]
        {
            assert_eq!(TASK_PARENT, "\\Spectra PDF Update Trial");
            assert_eq!(TASK_FOLDER, "\\Spectra PDF Update Trial\\System");
            assert_eq!(TASK_PATH, "\\Spectra PDF Update Trial\\System\\Update");
            assert_eq!(MACHINE_DIR, "Spectra PDF Update Trial");
            assert_eq!(
                UNINSTALL_KEY,
                r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Spectra PDF Update Trial"
            );
        }
        #[cfg(not(feature = "update-test-source"))]
        {
            assert_eq!(TASK_PARENT, "\\Spectra PDF");
            assert_eq!(TASK_FOLDER, "\\Spectra PDF\\System");
            assert_eq!(TASK_PATH, "\\Spectra PDF\\System\\Update");
            assert_eq!(MACHINE_DIR, "Spectra PDF Update");
            assert_eq!(
                UNINSTALL_KEY,
                r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Spectra PDF"
            );
        }
    }

    #[test]
    fn update_apply_request_is_bound_to_its_user_and_session() {
        let expected = RequesterIdentity { sid: "S-1-5-21-1".into(), session_id: 3 };
        assert!(requester_identity_matches(&expected, &RequesterIdentity { sid: "s-1-5-21-1".into(), session_id: 3 }));
        assert!(!requester_identity_matches(&expected, &RequesterIdentity { sid: "S-1-5-21-2".into(), session_id: 3 }));
        assert!(!requester_identity_matches(&expected, &RequesterIdentity { sid: "S-1-5-21-1".into(), session_id: 4 }));
    }

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn id(n: u8) -> String {
        format!("{:032x}", n)
    }

    #[test]
    fn the_installer_switches_are_silent_in_place_with_the_folder_last() {
        assert_eq!(
            installer_arguments(Path::new(r"C:\Program Files\Spectra PDF")),
            vec!["/S", "/UPDATE", "/acceptEULA", r"/D=C:\Program Files\Spectra PDF"]
        );
    }

    #[test]
    fn only_the_installer_deferral_exit_keeps_the_update_pending() {
        assert_eq!(installer_exit_outcome(0), Outcome::Installed);
        assert_eq!(installer_exit_outcome(INSTALLER_EXIT_DEFERRED), Outcome::Deferred);
        for code in [-1, 1, 2, 4, 5] {
            assert_eq!(installer_exit_outcome(code), Outcome::Failed);
        }
        let hooks = include_str!("../../nsis-hooks.nsh");
        let expected = format!("!define SPECTRA_INSTALL_DEFERRED {INSTALLER_EXIT_DEFERRED}");
        assert!(hooks.lines().any(|line| line == expected));
    }

    #[test]
    fn run_ids_are_exactly_32_lowercase_hex_digits() {
        assert!(is_run_id(&new_run_id()));
        assert!(is_run_id(&id(7)));
        for bad in ["", "abc", &"A".repeat(32), &"g".repeat(32), &"0".repeat(33), "../../../../../../../../../../x"] {
            assert!(!is_run_id(bad), "{bad}");
        }
    }

    #[test]
    fn only_exact_prepare_markers_enter_prepare_only_mode() {
        let names = vec![
            format!("{}.prepare", id(1)),
            format!("{}.prepare", id(1)),
            format!("{}.prepare", "A".repeat(32)),
            format!("{}.prepare", "g".repeat(32)),
            format!("{}.prepare.tmp", id(2)),
            format!("{}.exe", id(3)),
        ];
        let ids = prepare_request_ids(&names);
        assert_eq!(ids, vec![id(1)]);
        assert!(prepare_only_requested(false, &ids));
        assert!(prepare_only_requested(true, &[]));
        assert!(!prepare_only_requested(false, &[]));
        assert!(is_stage2_copy_name(STAGE2_EXE));
        assert!(is_stage2_copy_name(&format!("{STAGE2_EXE}-{}", id(2))));
        assert!(!is_stage2_copy_name("spectrapdf-update-helper.exe"));
    }

    #[test]
    fn apply_markers_are_exact_run_ids_and_route_before_legacy_installers() {
        let ids = apply_request_ids(&[
            format!("{}.apply", id(2)),
            format!("{}.apply", id(1)),
            format!("{}.apply", "A".repeat(32)),
            "../bad.apply".to_string(),
        ]);
        assert_eq!(ids, vec![id(1), id(2)]);
        let source = include_str!("system.rs").replace("\r\n", "\n");
        let stage2 = &source[source.find("pub fn stage2(").unwrap()..];
        let apply_route = stage2.find("return stage2_apply(").unwrap();
        let legacy_discovery = stage2.find("let pairs = inbox_pairs(").unwrap();
        assert!(apply_route < legacy_discovery);
    }

    #[test]
    fn the_legacy_installer_is_a_migration_path_only_before_176() {
        let legacy = Version::parse("2026.1129.175").unwrap();
        let first_staged = Version::parse(FIRST_STAGED_INSTALLED_UPDATE).unwrap();
        let future = Version::parse("2026.1129.177").unwrap();
        assert!(legacy_installer_allowed(legacy));
        assert!(!legacy_installer_allowed(first_staged));
        assert!(!legacy_installer_allowed(future));
        let source = include_str!("system.rs").replace("\r\n", "\n");
        let stage2 = &source[source.find("pub fn stage2(").unwrap()..];
        let legacy_discovery = stage2.find("let pairs = inbox_pairs(").unwrap();
        let legacy_gate = stage2.find("if !legacy_installer_allowed(Version::running())").unwrap();
        assert!(legacy_discovery < legacy_gate, "legacy pairs are blocked after discovery");
        assert!(legacy_gate < stage2.find("let candidates:").unwrap(), "blocked pairs cannot be verified or run");
    }

    #[test]
    fn disabled_updates_still_launch_recovery_for_an_interrupted_swap_or_size_retry() {
        assert!(!stage1_should_launch(true, false, false, false));
        assert!(stage1_should_launch(true, false, true, false));
        assert!(stage1_should_launch(true, true, false, false));
        assert!(stage1_should_launch(true, false, false, true));
        assert!(stage1_should_launch(false, false, false, false));
        let source = include_str!("system.rs").replace("\r\n", "\n");
        let stage1 = &source[source.find("pub fn stage1()").unwrap()..];
        assert!(stage1[..stage1.find("if !stage1_should_launch").unwrap()]
            .contains("layout.estimated_size_retry().exists()"));
    }

    #[cfg(windows)]
    #[test]
    fn pruning_old_results_keeps_an_aged_size_retry_marker() {
        let temp = tempfile::tempdir().unwrap();
        let layout = MachineLayout::under(temp.path());
        fs::create_dir_all(&layout.results).unwrap();
        let marker = layout.estimated_size_retry();
        let stale_result = layout.results.join(format!("{}.json", id(1)));
        fs::write(&marker, b"retry").unwrap();
        fs::write(&stale_result, b"old result").unwrap();
        let past = SystemTime::now() - std::time::Duration::from_secs(31 * 24 * 3600);
        for path in [&marker, &stale_result] {
            fs::OpenOptions::new().write(true).open(path).unwrap()
                .set_times(fs::FileTimes::new().set_modified(past)).unwrap();
        }

        prune(&layout, &[]);

        assert!(marker.exists(), "a failed registration remains retryable after pruning");
        assert!(!stale_result.exists(), "ordinary aged run results are still removed");
    }

    #[test]
    fn prepared_or_176_plus_waiters_never_fall_back_to_the_full_installer() {
        let legacy = v("2026.1129.175");
        let staged = v(FIRST_STAGED_INSTALLED_UPDATE);
        assert!(waiter_uses_legacy_fallback(false, legacy));
        assert!(!waiter_uses_legacy_fallback(true, legacy));
        assert!(!waiter_uses_legacy_fallback(false, staged));
    }

    #[test]
    fn the_waiter_relaunches_only_after_recovery_settles_the_swap() {
        assert!(!waiter_should_relaunch(true, false, CandidateState::Live, true));
        assert!(!waiter_should_relaunch(true, false, CandidateState::Live, false));
        assert!(waiter_should_relaunch(true, false, CandidateState::Exited(0), false));
        assert!(!waiter_should_relaunch(true, true, CandidateState::Exited(0), false));
        assert!(waiter_should_relaunch(true, true, CandidateState::Exited(1), false));
        assert!(waiter_should_relaunch(true, true, CandidateState::Unknown, false));
        assert!(!waiter_should_relaunch(false, false, CandidateState::Unknown, false));
    }

    #[test]
    fn a_late_terminal_result_is_reconciled_only_for_its_exact_run() {
        let run_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let mut activated = result(run_id, Outcome::Installed, 200);
        activated.activation_observed = true;
        assert!(is_terminal_result_for_run(&activated, run_id));
        assert!(!waiter_should_relaunch(
            true, activated.activation_observed, CandidateState::Exited(0), false,
        ));
        assert!(!is_terminal_result_for_run(
            &activated,
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        ));
        assert!(!is_terminal_result_for_run(&result(run_id, Outcome::Prepared, 201), run_id));
    }

    #[test]
    fn trial_measurement_uses_the_restart_request_time_and_five_second_target() {
        let completed = trial_measurement(&id(1), "2026.1129.176", 1_000, Some(6_000), 7_000, Outcome::Installed);
        assert_eq!(completed.elapsed_ms, Some(5_000));
        assert!(completed.within_five_second_target);
        let late = trial_measurement(&id(1), "2026.1129.176", 1_000, Some(6_001), 7_000, Outcome::Installed);
        assert_eq!(late.elapsed_ms, Some(5_001));
        assert!(!late.within_five_second_target);
        let failed = trial_measurement(&id(1), "2026.1129.176", 1_000, None, 7_000, Outcome::Failed);
        assert_eq!(failed.elapsed_ms, None);
        assert_eq!(failed.first_usable_at_ms, None);
        assert!(!failed.within_five_second_target);
        let unmeasured_install = trial_measurement(&id(1), "2026.1129.176", 1_000, None, 7_000, Outcome::Installed);
        assert_eq!(unmeasured_install.elapsed_ms, None);
        assert!(!unmeasured_install.within_five_second_target);
    }

    #[test]
    fn a_prepared_stage_is_reused_only_for_its_verified_identity() {
        let id_a = id(1);
        let id_b = id(2);
        let older = v("2026.1129.176");
        let newer = v("2026.1129.177");
        assert_eq!(
            prepared_stage_reuse(true, &id_a, newer, &id_a, newer),
            PreparedStageReuse::ExactMatch,
        );
        assert_eq!(
            prepared_stage_reuse(true, &id_a, newer, &id_b, newer),
            PreparedStageReuse::Preserve,
            "a different request cannot claim another run's stage",
        );
        assert_eq!(
            prepared_stage_reuse(true, &id_a, older, &id_b, newer),
            PreparedStageReuse::Preserve,
            "a failed newer preparation cannot erase an older Ready stage",
        );
        assert_eq!(
            prepared_stage_reuse(false, &id_a, newer, &id_a, newer),
            PreparedStageReuse::Replace,
            "an invalid stage cannot be reported as ready",
        );
    }

    #[cfg(windows)]
    #[test]
    fn an_interrupted_uncommitted_trial_rolls_back_and_records_the_failed_version() {
        check_interrupted_trial_rollback(trial::Phase::Starting);
        check_interrupted_trial_rollback(trial::Phase::ReadyToCommit);
        check_interrupted_trial_rollback(trial::Phase::Committed);
    }

    #[cfg(windows)]
    fn check_interrupted_trial_rollback(phase: trial::Phase) {
        use std::process::{Command, Stdio};
        let mut candidate = (phase == trial::Phase::ReadyToCommit).then(|| {
            let mut command = Command::new("cmd.exe");
            command.args(["/d", "/c", "more"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
            crate::process_job::ProcessJob::spawn(command, 0).unwrap()
        });
        let identity = candidate.as_ref().map(|(process, _)| TrialProcess {
            pid: process.id(), started: proc::creation_time(process.id()).unwrap(),
        });
        let temp = tempfile::tempdir().unwrap();
        let machine = MachineLayout::under(&temp.path().join("program-data"));
        fs::create_dir_all(&machine.inbox).unwrap();
        fs::create_dir_all(&machine.results).unwrap();
        fs::create_dir_all(&machine.system).unwrap();
        let root = temp.path().join("install");
        let app_layout = super::super::portable_update::Layout::new(&root);
        fs::create_dir_all(&app_layout.staged).unwrap();
        fs::create_dir_all(&app_layout.backup).unwrap();
        fs::create_dir_all(root.join("engine")).unwrap();
        fs::write(root.join("engine/payload.bin"), b"new").unwrap();
        fs::create_dir_all(app_layout.backup.join("engine")).unwrap();
        fs::write(app_layout.backup.join("engine/payload.bin"), b"old").unwrap();
        let run_id = id(7);
        super::super::portable_update::write_json(&app_layout.staged_record, &super::super::installed_stage::InstalledStageRecord {
            run_id: run_id.clone(), version: "2026.1129.177".into(), from_version: "2026.1129.176".into(), automatic: true, estimated_size_kib: None,
        }).unwrap();
        super::super::portable_update::write_json(&app_layout.swap_record, &super::super::portable_update::SwapRecord {
            version: "2026.1129.177".into(), created_at_ms: now_millis(), trial_run_id: Some(run_id.clone()), helper_pid: 1234, helper_started: 1,
            names: vec!["engine".into()], rolling_back: false,
        }).unwrap();
        fs::write(machine.inbox.join(format!("{run_id}.apply")), "request").unwrap();
        let journal = machine.system.join(trial::JOB_RECORD);
        trial::write_job_record(&journal, &trial::JobRecord {
            run_id: run_id.clone(), version: "2026.1129.177".into(), from_version: "2026.1129.176".into(),
            job_id: new_run_id(), phase, candidate: identity, usable_at_ms: None, activation_ready_at_ms: None,
            activation_observed: false,
        }).unwrap();

        recover_trial(&machine, &app_layout).unwrap();

        if let Some((child, _)) = candidate.as_mut() {
            assert!(child.try_wait().unwrap().is_some(), "recovery ends the exact precommit candidate");
        }
        assert_eq!(fs::read(root.join("engine/payload.bin")).unwrap(), b"old");
        assert!(!journal.exists());
        assert!(!app_layout.swap_record.exists());
        assert!(!app_layout.staged_record.exists(), "a retry can prepare a fresh stage");
        assert!(!app_layout.staged.exists(), "a retry is not blocked by the rolled-back payload");
        assert!(!machine.inbox.join(format!("{run_id}.apply")).exists());
        assert_eq!(read_result(&machine.result_path(&run_id)).unwrap().outcome, Outcome::Failed);
        let last: LastApply = super::super::portable_update::read_json(&app_layout.last_apply).unwrap();
        assert_eq!(last.version, "2026.1129.177");
        assert_eq!(last.outcome, Outcome::Failed);
    }

    #[cfg(windows)]
    #[test]
    fn a_durable_usable_trial_survives_coordinator_loss_without_closing_the_live_candidate() {
        use std::process::{Command, Stdio};

        let temp = tempfile::tempdir().unwrap();
        let machine = MachineLayout::under(&temp.path().join("program-data"));
        let app = super::super::portable_update::Layout::new(&temp.path().join("install"));
        for dir in [&machine.system, &machine.results, &app.backup] { fs::create_dir_all(dir).unwrap(); }
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "more"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        let (mut candidate, containment) = crate::process_job::ProcessJob::spawn(command, 0).unwrap();
        let candidate_identity = TrialProcess {
            pid: candidate.id(), started: proc::creation_time(candidate.id()).unwrap(),
        };
        let run_id = id(4);
        let version = "2026.1129.177";
        super::super::portable_update::write_json(&app.swap_record, &super::super::portable_update::SwapRecord {
            version: version.into(), created_at_ms: 0, trial_run_id: Some(run_id.clone()),
            helper_pid: 1, helper_started: 1, names: vec![MAIN_EXE.into()], rolling_back: false,
        }).unwrap();
        super::super::portable_update::write_json(&app.staged_record, &super::super::installed_stage::InstalledStageRecord {
            run_id: run_id.clone(), version: version.into(), from_version: "2026.1129.176".into(), automatic: true, estimated_size_kib: None,
        }).unwrap();
        let record = trial::JobRecord { run_id: run_id.clone(), version: version.into(),
            from_version: "2026.1129.176".into(), job_id: id(5), phase: trial::Phase::Usable, candidate: Some(candidate_identity),
            usable_at_ms: Some(200), activation_ready_at_ms: Some(100), activation_observed: true };
        let journal = machine.system.join(trial::JOB_RECORD);
        trial::write_job_record(&journal, &record).unwrap();
        fs::write(app.root.join(MAIN_EXE), b"new").unwrap();
        fs::write(app.backup.join(MAIN_EXE), b"old").unwrap();
        recover_trial(&machine, &app).unwrap();
        assert!(candidate.try_wait().unwrap().is_none(), "recovery must not close a candidate with durable UI-ready evidence");
        assert_eq!(fs::read(app.root.join(MAIN_EXE)).unwrap(), b"new");
        assert!(!app.swap_record.exists());
        assert!(!journal.exists());
        let result = read_result(&machine.result_path(&run_id)).unwrap();
        assert_eq!(result.outcome, Outcome::Installed);
        assert_eq!(result.usable_at_ms, Some(200), "recovery preserves the durable activation time");
        drop(containment);
        let _ = candidate.wait();
    }

    #[cfg(windows)]
    #[test]
    fn visible_trial_is_not_committed_until_input_activation_is_observed() {
        let pending = trial::JobRecord {
            run_id: id(1), version: "2026.1129.177".into(), from_version: "2026.1129.176".into(),
            job_id: id(2), phase: trial::Phase::Committed, candidate: None,
            usable_at_ms: None, activation_ready_at_ms: Some(100), activation_observed: false,
        };
        assert!(!trial::is_committed(&pending), "a readiness handshake alone cannot commit the swap");
        let prematurely_usable = trial::JobRecord { phase: trial::Phase::Usable, ..pending.clone() };
        assert!(!trial::is_committed(&prematurely_usable), "an input-ready trial cannot be finalized before activation");
        let active = trial::activated_record(&pending);
        assert!(trial::is_committed(&active));
        assert!(active.activation_observed);
        assert_eq!(active.usable_at_ms, None, "activation is not a first-usable measurement");
        let window_ready = trial::window_ready_record(&active, 125);
        assert_eq!(window_ready.usable_at_ms, Some(125));
        let hidden_success = trial::JobRecord {
            phase: trial::Phase::Usable, activation_ready_at_ms: None, activation_observed: false, ..pending
        };
        assert!(trial::is_committed(&hidden_success), "headless preparation does not use the visible input handshake");

        let source = include_str!("system.rs").replace("\r\n", "\n");
        let run = &source[source.find("fn run_candidate(").unwrap()..];
        let activation = run.find("await_candidate_activation(").unwrap();
        let durable_active = run.find("activated_record(transaction)").unwrap();
        let ready_ack = run.find("INPUT_ACTIVE_ACK").unwrap();
        let window_ready = run.find("INPUT_WINDOW_READY").unwrap();
        let measured_usable = run.find("window_ready_record(transaction, usable_at_ms)").unwrap();
        assert!(activation < durable_active, "SYSTEM persists activation only after the input activation handshake");
        assert!(durable_active < ready_ack && ready_ack < window_ready && window_ready < measured_usable,
            "SYSTEM records first usability after the durable activation ACK and UI-turn-ready signal");
        let post_commit = &run[ready_ack..run.find("Some(false) =>").unwrap()];
        assert!(!post_commit.contains("terminate_and_wait("),
            "a missing post-commit timing signal must never terminate a possibly usable candidate");

        let stage2 = &source[source.find("fn stage2_apply(").unwrap()..];
        let committed_error = stage2.find("if trial::is_committed(&transaction)").unwrap();
        let first_termination = stage2.find("if !job.terminate_and_wait(TRIAL_STOP_TIMEOUT)").unwrap();
        assert!(committed_error < first_termination,
            "committed trial errors must be finalized before any precommit process termination");

        let finish = &source[source.find("fn finish_trial(").unwrap()..];
        let registration = finish.find("update_uninstall_display_version(&record.version)").unwrap();
        let result = finish.find("write_json(&layout.result_path(&record.run_id)").unwrap();
        assert!(registration < result,
            "the installed registration is repaired before the update is reported complete");
    }

    #[test]
    fn candidate_input_remains_fenced_until_system_persists_activation() {
        let source = include_str!("../app_windows.rs").replace("\r\n", "\n");
        let activation = &source[source.find("fn activate_update_trial_window(").unwrap()..];
        let callback = activation.find("app.run_on_main_thread").unwrap();
        let enable = activation.find("EnableWindow(hwnd, true)").unwrap();
        let native_focus = activation.find("SetForegroundWindow(main_hwnd)").unwrap();
        let durable_activation = activation.find("report_trial_input_confirmed()").unwrap();
        let release = activation.find("release_trial_input()").unwrap();
        let callback_return = activation.find("send.send(result)").unwrap();
        let visible = activation.find("IsWindowVisible(main_hwnd)").unwrap();
        let enabled = activation.find("IsWindowEnabled(main_hwnd)").unwrap();
        assert!(callback < enable && enable < native_focus && native_focus < visible && visible < durable_activation);
        assert!(enabled < durable_activation && durable_activation < release && release < callback_return);
        assert!(!activation.contains("GetForegroundWindow"),
            "foreground restrictions must not reject an otherwise visible and input-ready candidate");
    }

    #[cfg(windows)]
    #[test]
    fn a_visible_candidate_never_dispatches_input_while_the_system_handshake_is_pending() {
        let source = include_str!("../app_windows.rs").replace("\r\n", "\n");
        let activation = &source[source.find("fn activate_update_trial_window(").unwrap()..];
        let callback_end = activation.find("receive.recv_timeout").unwrap();
        let callback = &activation[..callback_end];
        assert!(callback.contains("run_on_main_thread"));
        assert!(callback.contains("report_trial_input_confirmed()?"));
        assert!(callback.contains("release_trial_input();"));
        assert!(callback.find("report_trial_input_confirmed()?").unwrap() < callback.find("release_trial_input();").unwrap());
        assert!(callback.contains("EnableWindow(hwnd, false)"), "failed activation is disabled before the event loop returns");
    }

    #[cfg(windows)]
    #[test]
    fn a_prepare_only_run_returns_before_installer_discovery_or_execution() {
        let source = include_str!("system.rs").replace("\r\n", "\n");
        let stage2 = &source[source.find("pub fn stage2(").unwrap()..];
        let prepare_route = stage2.find("return stage2_prepare(").unwrap();
        assert!(prepare_route < stage2.find("let pairs = inbox_pairs(").unwrap());
        let prepare = &source[source.find("fn stage2_prepare(").unwrap()..];
        let prepare = &prepare[..prepare.find("\n}\n").unwrap()];
        assert!(!prepare.contains("run_installer("));
        assert!(!prepare.contains("installer_arguments("));
    }

    #[cfg(windows)]
    #[test]
    fn preparation_removes_abandoned_extraction_and_checks_reused_stage_identity() {
        let source = include_str!("system.rs").replace("\r\n", "\n");
        let prepare = &source[source.find("fn stage2_prepare(").unwrap()..];
        let prepare = &prepare[..prepare.find("\n}\n").unwrap()];
        assert!(prepare.contains("fs::remove_dir_all(&stage_layout.staging)"));
        assert!(prepare.contains("validate_signed_install_tree(&stage_layout.staged"));
        assert!(prepare.contains("prepared_stage_reuse(valid, &record.run_id, staged_version, id, version)"));
    }

    #[cfg(windows)]
    #[test]
    fn installed_apply_avoids_post_restart_tree_scans_and_long_process_waits() {
        let source = include_str!("system.rs").replace("\r\n", "\n");
        let apply = &source[source.find("fn stage2_apply(").unwrap()..];
        let apply = &apply[..apply.find("\n#[cfg(windows)]").unwrap()];
        assert!(apply.contains("swap_installed_provisionally_with_admission("));
        assert!(apply.contains("proc::processes_using(instdir"));
        assert!(!apply.contains("wait_until_unused("));
        assert!(!apply.contains("validate_signed_install_tree("));
        assert!(apply.contains("Duration::from_secs(2)"));
    }

    #[test]
    fn only_complete_pairs_with_run_ids_are_candidates() {
        let names: Vec<String> = [
            format!("{}.exe", id(1)),
            format!("{}.sig", id(1)),
            format!("{}.exe", id(2)),
            format!("{}.exe.part", id(3)),
            format!("{}.sig", id(3)),
            "evil.exe".to_string(),
            "evil.sig".to_string(),
        ]
        .into_iter()
        .collect();
        assert_eq!(inbox_pairs(&names), vec![id(1)]);
    }

    #[test]
    fn the_newest_eligible_candidate_runs_and_older_ones_follow_it() {
        let plan = plan_apply(
            v("2026.1014.156"),
            vec![
                (id(1), Ok(v("2026.1101.160"))),
                (id(2), Ok(v("2026.1020.158"))),
                (id(3), Ok(v("2026.1014.156"))),
                (id(4), Err("bad signature".to_string())),
            ],
        );
        assert_eq!(plan.install, Some((id(1), v("2026.1101.160"))));
        assert_eq!(plan.superseded, vec![id(2)]);
        assert_eq!(
            plan.settled,
            vec![
                (id(3), Outcome::Installed, "2026.1014.156".to_string()),
                (id(4), Outcome::Failed, String::new()),
            ]
        );
    }

    #[test]
    fn nothing_runs_when_no_candidate_is_newer() {
        let plan = plan_apply(v("2026.1101.160"), vec![(id(1), Ok(v("2026.1014.156")))]);
        assert_eq!(plan.install, None);
        assert_eq!(plan.settled, vec![(id(1), Outcome::Installed, "2026.1101.160".to_string())]);
    }

    #[test]
    fn write_rights_of_other_accounts_are_found_and_inherit_only_entries_are_not() {
        const WRITE_DATA: u32 = 0x2;
        const READ_EXECUTE: u32 = 0x1200a9;
        const DELETE_CHILD: u32 = 0x40;
        assert!(ace_lets_untrusted_write("S-1-5-11", WRITE_DATA, false, risk::FILE));
        assert!(ace_lets_untrusted_write("S-1-5-32-545", 0x1301bf, false, risk::INSTALL_DIR));
        assert!(ace_lets_untrusted_write("S-1-5-21-1-2-3-1001", DELETE_CHILD, false, risk::INSTALL_DIR));
        assert!(!ace_lets_untrusted_write("S-1-5-21-1-2-3-1001", DELETE_CHILD, false, risk::FILE));
        assert!(!ace_lets_untrusted_write("S-1-5-11", 0x1301bf, true, risk::INSTALL_DIR));
        assert!(!ace_lets_untrusted_write("S-1-5-32-545", READ_EXECUTE, false, risk::INSTALL_DIR));
        assert!(!ace_lets_untrusted_write("S-1-5-11", 0x4, false, risk::ANCESTOR));
        for trusted in [SID_SYSTEM, SID_ADMINISTRATORS, SID_TRUSTED_INSTALLER, SID_CREATOR_OWNER] {
            assert!(!ace_lets_untrusted_write(trusted, 0x1f01ff, false, risk::INSTALL_DIR));
        }
        assert!(owner_is_trusted(SID_ADMINISTRATORS));
        assert!(!owner_is_trusted("S-1-5-21-1-2-3-1001"));
    }

    #[test]
    fn the_task_runs_the_fixed_action_as_system() {
        let xml = task_xml(Path::new(r"C:\Program Files\Spectra & Co\spectrapdf.exe"));
        assert!(xml.contains("<UserId>S-1-5-18</UserId>"));
        assert!(xml.contains(r#"<Command>"C:\Program Files\Spectra &amp; Co\spectrapdf.exe"</Command>"#));
        assert!(xml.contains("<Arguments>--system-update</Arguments>"));
        assert!(!xml.contains("<Triggers>"));
    }

    #[cfg(windows)]
    #[test]
    fn the_system_installer_gets_a_private_temp_folder() {
        let layout = MachineLayout::under(Path::new(r"C:\ProgramData"));
        assert_eq!(
            layout.installer_temp,
            Path::new(r"C:\ProgramData").join(MACHINE_DIR).join("temp")
        );
        let env = installer_environment(&layout.installer_temp);
        assert_eq!(env[0], ("TEMP", layout.installer_temp.clone()));
        assert_eq!(env[1], ("TMP", layout.installer_temp.clone()));
        let source = include_str!("system.rs").replace("\r\n", "\n");
        let run = &source[source.find("fn run_installer(").unwrap()..];
        let run = &run[..run.find("
}
").unwrap()];
        assert!(run.contains(".envs(installer_environment(temp))"));
        let stage2 = &source[source.find("pub fn stage2(").unwrap()..];
        let renew = stage2.find("renew_private(&layout.installer_temp)").expect("a fresh temp folder per run");
        assert!(renew < stage2.find("run_installer(&installer").unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn every_security_descriptor_parses() {
        for sddl in [SDDL_ROOT, SDDL_INBOX, SDDL_RESULTS, SDDL_PRIVATE, SDDL_INSTALLED_UPDATE, SDDL_TASK] {
            assert!(sddl_is_valid(sddl), "{sddl}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_this_account_owns_is_reported_as_unsafe_for_the_task() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join(MAIN_EXE);
        fs::write(&exe, b"x").unwrap();
        let found = untrusted_writers(&exe).unwrap();
        assert!(!found.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_linked_or_second_named_inbox_file_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.exe");
        fs::write(&file, b"x").unwrap();
        assert!(open_held_file(&file).is_ok());
        fs::hard_link(&file, temp.path().join("b.exe")).unwrap();
        assert!(open_held_file(&file).unwrap_err().contains("more than one name"));
        assert!(open_held_file(temp.path()).is_err());
    }

    fn result(run_id: &str, outcome: Outcome, completed_at_ms: u64) -> RunResult {
        RunResult {
            run_id: run_id.to_string(),
            outcome,
            version: String::new(),
            completed_at_ms,
            usable_at_ms: None,
            activation_observed: false,
            trial_process: None,
            diagnostic: None,
        }
    }

    #[test]
    fn prepare_diagnostics_are_bounded_and_old_results_remain_compatible() {
        let input = format!("native load failed\r\n{}", "x".repeat(MAX_PREPARE_DIAGNOSTIC_CHARS + 100));
        let diagnostic = bounded_prepare_diagnostic(&input).expect("diagnostic");
        assert_eq!(diagnostic.len(), MAX_PREPARE_DIAGNOSTIC_CHARS);
        assert!(!diagnostic.chars().any(char::is_control));
        assert_eq!(bounded_prepare_diagnostic("\r\n\t"), None);

        let mut with_detail = result("run", Outcome::Failed, 42);
        with_detail.diagnostic = Some("bounded error detail".to_string());
        let encoded = serde_json::to_vec(&with_detail).unwrap();
        let decoded: RunResult = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.diagnostic.as_deref(), Some("bounded error detail"));

        let old = br#"{"runId":"run","outcome":"failed","version":"","completedAtMs":42,"usableAtMs":null,"activationObserved":false,"trialProcess":null}"#;
        let decoded: RunResult = serde_json::from_slice(old).unwrap();
        assert_eq!(decoded.diagnostic, None);
    }

    #[test]
    fn a_result_from_an_earlier_attempt_of_the_same_run_is_not_this_attempts_answer() {
        let temp = tempfile::tempdir().unwrap();
        let layout = MachineLayout::under(temp.path());
        fs::create_dir_all(&layout.results).unwrap();
        let path = layout.result_path(&id(1));
        super::super::portable_update::write_json(&path, &result(&id(1), Outcome::Deferred, 1_000)).unwrap();
        assert_eq!(fresh_result(&path, 2_000), None);
        super::super::portable_update::write_json(&path, &result(&id(1), Outcome::Installed, 2_000)).unwrap();
        assert_eq!(fresh_result(&path, 2_000).map(|r| r.outcome), Some(Outcome::Installed));
    }

    #[test]
    fn stage_one_clears_the_results_of_the_pairs_it_hands_on() {
        let temp = tempfile::tempdir().unwrap();
        let layout = MachineLayout::under(temp.path());
        fs::create_dir_all(&layout.results).unwrap();
        for n in [1, 2] {
            super::super::portable_update::write_json(
                &layout.result_path(&id(n)),
                &result(&id(n), Outcome::Deferred, 1),
            )
            .unwrap();
        }
        clear_stale_results(&layout, &[id(1)]);
        assert!(!layout.result_path(&id(1)).exists());
        assert!(layout.result_path(&id(2)).exists());
    }

    #[cfg(windows)]
    #[test]
    fn shared_update_leases_exclude_installers_and_uninstallers() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("maintenance.lock");
        let first = MaintenanceLease::shared(&path).expect("the first update worker lease");
        let second = MaintenanceLease::shared(&path).expect("stage 1 and stage 2 may coexist");
        assert!(MachineLock::take(&path).is_none(), "an exclusive maintenance owner is blocked by either update worker");
        drop(second);
        drop(first);
        assert!(MachineLock::take(&path).is_some(), "setup or uninstall can acquire the exclusive lease after workers exit");
    }

    #[cfg(windows)]
    #[test]
    fn uninstall_cleanup_preserves_the_maintenance_file_held_by_nsis() {
        let temp = tempfile::tempdir().unwrap();
        let layout = MachineLayout::under(&temp.path().join("program-data"));
        for dir in [&layout.inbox, &layout.results, &layout.system, &layout.verified] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(layout.maintenance_lock(), b"").unwrap();
        fs::write(layout.inbox.join("stale.request"), b"stale").unwrap();
        fs::write(layout.system.join("old-stage2.exe"), b"stale").unwrap();
        let nsis_lease = MachineLock::take(&layout.maintenance_lock()).unwrap();

        clean_update_state_for_uninstall(&layout).unwrap();

        assert!(layout.maintenance_lock().exists(), "the parent installer keeps the path locked through uninstall cleanup");
        assert!(layout.system.exists());
        assert!(!layout.inbox.exists());
        assert!(!layout.results.exists());
        assert!(!layout.verified.exists());
        assert!(!layout.system.join("old-stage2.exe").exists());
        drop(nsis_lease);
    }

    #[cfg(windows)]
    #[test]
    fn only_one_holder_takes_the_stage_two_lock() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("stage2.lock");
        let first = MachineLock::take(&path).expect("the first holder");
        assert!(MachineLock::take(&path).is_none());
        assert!(fs::OpenOptions::new().read(true).open(&path).is_err(), "no reader shares the lock");
        drop(first);
        assert!(MachineLock::take(&path).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn a_held_verified_copy_cannot_be_replaced_while_the_installer_runs() {
        use crate::updates::verify::{self, fixtures};
        let temp = tempfile::tempdir().unwrap();
        let staged = temp.path().join("staged.exe");
        fs::write(&staged, fixtures::INSTALLER).unwrap();
        let signature = verify::signature(&verify::signature_text(fixtures::INSTALLER_SIG).unwrap()).unwrap();
        let key = verify::public_key(fixtures::PUBLIC_KEY).unwrap();
        let expected = Artifact::Installer.signed_name(v("2026.1101.160"));
        let copy = temp.path().join("copy.exe");
        let held = hold_verified_copy(&staged, &copy, &signature, &key, &expected).unwrap();
        assert!(fs::OpenOptions::new().write(true).open(&copy).is_err(), "a writer is shut out");
        assert!(fs::rename(&copy, temp.path().join("moved.exe")).is_err(), "a rename is shut out");
        assert!(fs::remove_file(&copy).is_err(), "a delete is shut out");
        assert!(fs::File::open(&copy).is_ok(), "the installer can still open it");
        drop(held);
        assert!(fs::remove_file(&copy).is_ok());

        let mut tampered = fixtures::INSTALLER.to_vec();
        tampered[0] ^= 1;
        fs::write(&staged, tampered).unwrap();
        assert!(hold_verified_copy(&staged, &copy, &signature, &key, &expected).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn every_machine_folder_fixes_its_owner_and_primary_group() {
        for sddl in [SDDL_ROOT, SDDL_INBOX, SDDL_RESULTS, SDDL_PRIVATE] {
            assert!(sddl.starts_with("O:BAG:SYD:P"), "{sddl}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_timed_out_installer_and_every_process_it_started_end_before_the_wait_returns() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("temp");
        fs::create_dir_all(&work).unwrap();
        let mut command = std::process::Command::new("cmd.exe");
        command
            .args(["/d", "/c", "ping -n 60 127.0.0.1 > held.txt"])
            .current_dir(&work)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let error = watch_in_job(command, Duration::from_millis(1500)).unwrap_err();
        assert!(error.contains("did not finish in time"), "{error}");
        let cleanup_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match fs::remove_dir_all(&work) {
                Ok(()) => break,
                Err(error) if Instant::now() >= cleanup_deadline => {
                    panic!("no process of the job still holds the temp folder: {error}");
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }

        let mut quick = std::process::Command::new("cmd.exe");
        quick.args(["/d", "/c", "exit 3"]).stdin(std::process::Stdio::null());
        assert_eq!(watch_in_job(quick, Duration::from_secs(30)), Ok(3));
    }

    #[test]
    fn set_aside_private_folders_are_removed_on_a_later_run() {
        let temp = tempfile::tempdir().unwrap();
        let old = temp.path().join(format!("temp.old-{}", id(1)));
        let other = temp.path().join(format!("verified.old-{}", id(2)));
        let unrelated = temp.path().join("temp.old-notarunid");
        for dir in [&old, &other, &unrelated] {
            fs::create_dir_all(dir.join("nsis")).unwrap();
            fs::write(dir.join("nsis").join("a.dll"), b"x").unwrap();
        }
        remove_set_aside(temp.path(), "temp");
        assert!(!old.exists());
        assert!(other.exists(), "another folder's copies stay");
        assert!(unrelated.exists(), "a name that is not a set-aside copy stays");
    }

    #[cfg(windows)]
    #[test]
    fn results_of_unverified_pairs_carry_the_version_their_signature_names() {
        use crate::updates::verify::{self, fixtures};
        let temp = tempfile::tempdir().unwrap();
        let layout = MachineLayout::under(temp.path());
        fs::create_dir_all(&layout.inbox).unwrap();
        fs::create_dir_all(&layout.results).unwrap();
        fs::write(layout.inbox.join(format!("{}.sig", id(1))), verify::signature_text(fixtures::INSTALLER_SIG).unwrap())
            .unwrap();
        fs::write(layout.inbox.join(format!("{}.sig", id(2))), "not a signature").unwrap();
        settle_claimed(&layout, &[id(1), id(2)], Outcome::Failed);
        assert_eq!(read_result(&layout.result_path(&id(1))).unwrap().version, "2026.1101.160");
        assert_eq!(read_result(&layout.result_path(&id(2))).unwrap().version, "");
        let source = include_str!("system.rs").replace("\r\n", "\n");
        let stage2 = &source[source.find("pub fn stage2(").unwrap()..];
        let stage2 = &stage2[..stage2.find("\n}\n").unwrap()];
        assert!(!stage2.contains("Outcome::Failed, \"\""), "no failure result leaves the version out");
        assert!(stage2.contains("Outcome::Deferred, &version.to_string()"));
    }

    #[test]
    fn waiter_arguments_round_trip() {
        let args = AwaitArgs {
            run_id: id(9),
            parent: 4242,
            instdir: PathBuf::from(r"C:\Program Files\Spectra PDF"),
            staged: PathBuf::from(r"C:\ProgramData\Spectra PDF Update\inbox\x.exe"),
            version: "2026.1101.160".to_string(),
            state_dir: PathBuf::from(r"C:\Users\a\AppData\Local\com.spectrapdf.app\updates"),
            relaunch: true,
            prepared_stage: false,
            restart_requested_at_ms: 123456,
        };
        let argv = args.to_args();
        assert_eq!(argv[0], "--await-update");
        assert_eq!(AwaitArgs::parse(&argv[1..]), Some(args.clone()));
        let mut prepared = args.clone();
        prepared.prepared_stage = true;
        assert_eq!(AwaitArgs::parse(&prepared.to_args()[1..]), Some(prepared));
        let mut bad = argv[1..].to_vec();
        bad[1] = "nothex".to_string();
        assert_eq!(AwaitArgs::parse(&bad), None);
    }
}
