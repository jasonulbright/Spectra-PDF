//! Automatic updates: the version check, the background download and
//! verification, the staging, and the apply at the app's final exit.
//!
//! The manifest is unauthenticated and supplies only a release number and a
//! signature. Every address is compiled in ([`source`]), every artifact is
//! verified against the compiled-in key with its trusted comment bound to the
//! expected file name, and nothing older than or equal to the running version
//! is ever offered. The machine policy `DisableAutoUpdate` outranks every
//! preference, and the SYSTEM task reads it again before it runs anything.

pub mod cli;
pub mod installed_stage;
pub mod portable_update;
pub mod proc;
pub mod source;
pub mod system;
pub mod verify;
pub mod version;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use portable_update::{Layout, StagedRecord};
use source::Artifact;
use system::{LastApply, Outcome};
use version::Version;

pub const STATUS_EVENT: &str = "update://status";

const MANIFEST_CAP: u64 = 1024 * 1024;
const FREE_SPACE_MARGIN: u64 = 256 * 1024 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const FIRST_STAGED_INSTALLED_UPDATE: &str = "2026.1129.176";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ContainerKind {
    Installed,
    Portable,
    Unsupported,
}

impl ContainerKind {
    /// Whether this container downloads and applies updates itself.
    pub fn applies(self) -> bool {
        self != ContainerKind::Unsupported
    }

    fn artifact(self) -> Option<Artifact> {
        match self {
            ContainerKind::Installed => Some(Artifact::Installer),
            ContainerKind::Portable => Some(Artifact::Portable),
            ContainerKind::Unsupported => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Idle,
    Checking,
    Available,
    Downloading,
    Verifying,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FailureKind {
    Network,
    Signature,
    Disabled,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateError {
    pub kind: FailureKind,
    pub message: String,
}

impl UpdateError {
    fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        UpdateError {
            kind,
            message: message.into(),
        }
    }

    fn other(message: impl Into<String>) -> Self {
        Self::new(FailureKind::Other, message)
    }
}

fn from_release((failure, message): (crate::net::ReleaseFailure, String)) -> UpdateError {
    match failure {
        crate::net::ReleaseFailure::Network => UpdateError::new(FailureKind::Network, message),
        crate::net::ReleaseFailure::Disk | crate::net::ReleaseFailure::Refused => UpdateError::other(message),
    }
}

fn from_verify(error: verify::VerifyError) -> UpdateError {
    match error {
        verify::VerifyError::Signature(m) => UpdateError::new(FailureKind::Signature, m),
        verify::VerifyError::Io(m) => UpdateError::other(m),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastApplyStatus {
    pub outcome: Outcome,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub policy_disabled: bool,
    pub container: ContainerKind,
    pub phase: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<FailureKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_apply: Option<LastApplyStatus>,
    /// The version whose apply failed: it is prepared only on an Install click.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prefs {
    pub check_on_launch: bool,
    pub apply_automatically: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            check_on_launch: true,
            apply_automatically: true,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub version: String,
}

// ── Decisions ─────────────────────────────────────────────────────────────

pub fn launch_check_allowed(policy: bool, prefs: Prefs) -> bool {
    !policy && prefs.check_on_launch
}

pub fn manual_check_allowed(policy: bool) -> bool {
    !policy
}

pub fn auto_prepare_allowed(policy: bool, prefs: Prefs, container: ContainerKind) -> bool {
    !policy && prefs.apply_automatically && container.applies()
}

pub fn prepare_allowed(policy: bool, container: ContainerKind) -> bool {
    !policy && container.applies()
}

/// How a staged update was prepared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageOrigin {
    /// The user clicked Install.
    Clicked,
    /// Prepared without a click because automatic install was on.
    Automatic,
}

/// A clicked stage always applies. An automatic stage applies only while
/// automatic install is still on, or when the user chose Restart now.
pub fn apply_at_exit_allowed(
    policy: bool,
    container: ContainerKind,
    staged: Option<StageOrigin>,
    apply_automatically: bool,
    relaunch: bool,
) -> bool {
    let wanted = match staged {
        None => false,
        Some(StageOrigin::Clicked) => true,
        Some(StageOrigin::Automatic) => apply_automatically || relaunch,
    };
    !policy && container.applies() && wanted
}

/// Whether the final exit relaunches: the quit that asked for the relaunch
/// must be the quit that holds the session seal at that exit, and the closing
/// window must be closing for that quit. A cancelled quit lifts its seal, so a
/// later exit never inherits its request; a window that was not part of the
/// quit closes with no quit id and never relaunches.
pub fn relaunch_applies(requested_by: Option<u64>, sealed_by: Option<u64>, closing_for: Option<u64>) -> bool {
    matches!(
        (requested_by, sealed_by, closing_for),
        (Some(asked), Some(sealed), Some(closing)) if asked == sealed && sealed == closing
    )
}

// ── The manifest ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: Version,
    /// `platforms` key to its base64 `signature`.
    pub signatures: BTreeMap<String, String>,
}

pub fn parse_manifest(bytes: &[u8]) -> Result<Manifest, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("The update manifest is not JSON: {e}"))?;
    let version = value
        .get("version")
        .and_then(|v| v.as_str())
        .and_then(Version::parse)
        .ok_or("The update manifest names no release number")?;
    let mut signatures = BTreeMap::new();
    if let Some(platforms) = value.get("platforms").and_then(|p| p.as_object()) {
        for (key, entry) in platforms {
            if let Some(signature) = entry.get("signature").and_then(|s| s.as_str()) {
                signatures.insert(key.clone(), signature.to_string());
            }
        }
    }
    Ok(Manifest { version, signatures })
}

// ── State ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct Offer {
    version: Version,
    /// The manifest's base64 signature for this container's artifact.
    signature: Option<String>,
    /// Optional signed payload assets for the staged installed updater. Old
    /// releases have neither key and continue through the installer path.
    installed_package: Option<InstalledPackageOffer>,
}

#[derive(Debug, Clone)]
struct InstalledPackageOffer {
    portable_signature: String,
    uninstaller_signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Staged {
    Installed {
        run_id: String,
        version: Version,
        installer: PathBuf,
        automatic: bool,
    },
    InstalledPrepared {
        run_id: String,
        version: Version,
        automatic: bool,
    },
    Portable {
        version: Version,
        automatic: bool,
    },
}

impl Staged {
    fn version(&self) -> Version {
        match self {
            Staged::Installed { version, .. }
            | Staged::InstalledPrepared { version, .. }
            | Staged::Portable { version, .. } => *version,
        }
    }

    fn automatic(&self) -> bool {
        match self {
            Staged::Installed { automatic, .. }
            | Staged::InstalledPrepared { automatic, .. }
            | Staged::Portable { automatic, .. } => *automatic,
        }
    }

    fn origin(&self) -> StageOrigin {
        if self.automatic() {
            StageOrigin::Automatic
        } else {
            StageOrigin::Clicked
        }
    }

    fn set_automatic(&mut self, value: bool) {
        match self {
            Staged::Installed { automatic, .. }
            | Staged::InstalledPrepared { automatic, .. }
            | Staged::Portable { automatic, .. } => *automatic = value,
        }
    }
}

/// A record written without an origin counts as automatic, so turning
/// automatic install off still holds it back.
pub(crate) fn automatic_by_default() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingRun {
    run_id: String,
    version: String,
    installer: PathBuf,
    #[serde(default = "automatic_by_default")]
    automatic: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreparedOrigin {
    run_id: String,
    automatic: bool,
}

struct Inner {
    prefs: Prefs,
    configured: bool,
    policy: bool,
    phase: Phase,
    version: Option<Version>,
    received: Option<u64>,
    total: Option<u64>,
    failure: Option<FailureKind>,
    last_apply: Option<LastApplyStatus>,
    failed: Option<Version>,
    offer: Option<Offer>,
    staged: Option<Staged>,
    working: bool,
    /// Startup restoration validates a prepared installed tree off-thread.
    /// Checks wait until it completes so they cannot enqueue a second prepare
    /// request while the recovered stage still owns its original run id.
    restoring: bool,
    deferred_check: Option<bool>,
    /// The user clicked Install for the current offer.
    clicked: bool,
    last_progress: Option<Instant>,
}

pub struct UpdateState {
    inner: Mutex<Inner>,
    /// Set only by the final exit ([`arm_relaunch_at_exit`]).
    relaunch: AtomicBool,
    /// The session seal id of the quit that asked to relaunch.
    relaunch_for: Mutex<Option<u64>>,
    /// Time of the Restart now request, used to measure first usable app.
    relaunch_requested_at_ms: AtomicU64,
    /// Renderer click onset for Restart now, captured before close prompts,
    /// write drains, and the coordinated session flush.
    restart_clicked_at_ms: AtomicU64,
    container: OnceLock<ContainerKind>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdateState {
    pub fn new() -> Self {
        UpdateState {
            inner: Mutex::new(Inner {
                prefs: Prefs::default(),
                configured: false,
                policy: false,
                phase: Phase::Idle,
                version: None,
                received: None,
                total: None,
                failure: None,
                last_apply: None,
                failed: None,
                offer: None,
                staged: None,
                working: false,
                restoring: false,
                deferred_check: None,
                clicked: false,
                last_progress: None,
            }),
            relaunch: AtomicBool::new(false),
            relaunch_for: Mutex::new(None),
            relaunch_requested_at_ms: AtomicU64::new(0),
            restart_clicked_at_ms: AtomicU64::new(0),
            container: OnceLock::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn container(&self) -> ContainerKind {
        *self.container.get_or_init(detect_container)
    }

    fn record_restart_click(&self, clicked_at_ms: u64) {
        self.restart_clicked_at_ms.store(clicked_at_ms.max(1), Ordering::SeqCst);
    }

    fn take_restart_click(&self) -> u64 {
        self.restart_clicked_at_ms.swap(0, Ordering::SeqCst)
    }

    pub fn status(&self) -> UpdateStatus {
        let container = self.container();
        let inner = self.lock();
        UpdateStatus {
            policy_disabled: inner.policy,
            container,
            phase: inner.phase,
            version: inner.version.map(|v| v.to_string()),
            received: inner.received,
            total: inner.total,
            failure: inner.failure,
            last_apply: inner.last_apply.clone(),
            failed_version: inner.failed.map(|v| v.to_string()),
        }
    }

    fn refresh_policy(&self) -> bool {
        let policy = crate::commands::machine_policy_set("DisableAutoUpdate");
        self.lock().policy = policy;
        policy
    }

    fn fail(&self, error: &UpdateError) {
        let mut inner = self.lock();
        inner.phase = Phase::Failed;
        inner.failure = Some(error.kind);
        inner.received = None;
        inner.total = None;
        inner.working = false;
    }

    /// A check that failed late. It fails the state only while the phase is
    /// still `Checking`: a download or a restored staged update that began
    /// during the check keeps its state, and `working` stays set.
    fn fail_check(&self, error: &UpdateError) {
        let mut inner = self.lock();
        if check_may_settle(inner.phase, inner.working) {
            inner.phase = Phase::Failed;
            inner.failure = Some(error.kind);
            inner.received = None;
            inner.total = None;
        }
    }
}

fn detect_container() -> ContainerKind {
    if !cfg!(windows)
        || (cfg!(debug_assertions) && !cfg!(feature = "update-test-source"))
        || crate::is_e2e_mode()
    {
        return ContainerKind::Unsupported;
    }
    match crate::portable::container() {
        Ok(crate::portable::Container::Installed) => ContainerKind::Installed,
        Ok(crate::portable::Container::Portable) => match crate::portable::exe_dir() {
            Ok(dir) if portable_root_writable(&dir) => ContainerKind::Portable,
            _ => ContainerKind::Unsupported,
        },
        _ => ContainerKind::Unsupported,
    }
}

fn portable_root_writable(root: &Path) -> bool {
    let dir = root.join(portable_update::UPDATE_DIR);
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let probe = dir.join(format!("probe-{}", std::process::id()));
    let written = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    written
}

fn state_dir(app: &AppHandle) -> Result<PathBuf, UpdateError> {
    app.path()
        .app_local_data_dir()
        .map(|dir| dir.join("updates"))
        .map_err(|e| UpdateError::other(format!("Cannot resolve the update folder: {e}")))
}

fn portable_layout() -> Result<Layout, UpdateError> {
    crate::portable::exe_dir().map(|dir| Layout::new(&dir)).map_err(UpdateError::other)
}

// ── Failed versions ───────────────────────────────────────────────────────

/// The version whose apply failed (not deferred). Its staged files are
/// removed at the next start and an automatic prepare never takes it again;
/// an Install click prepares it, and the clicked stage removes the record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedRecord {
    pub version: String,
}

fn newer(text: &str) -> Option<Version> {
    Version::parse(text).filter(|v| *v > Version::running())
}

/// The failed record and the last-apply record of a container.
fn failure_paths(app: &AppHandle, container: ContainerKind) -> Option<(PathBuf, PathBuf)> {
    match container {
        ContainerKind::Installed => {
            let state = state_dir(app).ok()?;
            let last = std::env::current_exe().ok()
                .and_then(|exe| exe.parent().map(|root| Layout::new(root).last_apply))
                .unwrap_or_else(|| state.join(system::LAST_APPLY_FILE));
            Some((state.join(system::FAILED_FILE), last))
        }
        ContainerKind::Portable => portable_layout().ok().map(|layout| (layout.failed, layout.last_apply)),
        ContainerKind::Unsupported => None,
    }
}

/// The failed version newer than the running one. A failed last-apply record
/// that the start has not read yet counts, so a check that runs before the
/// start's restore still sees the failure.
fn failed_version_in(failed: &Path, last_apply: &Path) -> Option<Version> {
    portable_update::read_json::<FailedRecord>(failed)
        .and_then(|r| newer(&r.version))
        .or_else(|| {
            portable_update::read_json::<LastApply>(last_apply)
                .filter(|r| r.outcome == Outcome::Failed)
                .and_then(|r| newer(&r.version))
        })
}

fn failed_version(app: &AppHandle, container: ContainerKind) -> Option<Version> {
    let (failed, last) = failure_paths(app, container)?;
    if container == ContainerKind::Installed {
        let state = state_dir(app).ok()?;
        return failed_installed_version_in(&state, &failed, &last, Version::running());
    }
    failed_version_in(&failed, &last)
}

fn failed_installed_version_in(state: &Path, failed: &Path, system_record: &Path, running: Version) -> Option<Version> {
    portable_update::read_json::<FailedRecord>(failed)
        .and_then(|r| Version::parse(&r.version))
        .filter(|version| *version > running)
        .or_else(|| {
            unseen_system_apply(state, system_record, running)
                .filter(|r| r.outcome == Outcome::Failed)
                .and_then(|r| Version::parse(&r.version))
        })
}

// ── Apply records of the installed app ────────────────────────────────
//
// The SYSTEM task writes one record into the install folder, where the account
// cannot remove it. The waiter writes another into the account's state folder.
// A restart trial is committed before either is certain to exist. The account
// keeps the identities of the applies it showed, so one apply shows once.
// Attempts of one staged run share an identity when they are deferred, so a
// deferral from the waiter always shows.

const SEEN_APPLY_FILE: &str = "installed-apply-seen.json";

/// An attempt can leave a record in one of the two places only, so a single
/// remembered identity would let an older record that stays in the install
/// folder show again.
const SEEN_APPLY_LIMIT: usize = 16;

fn same_apply(a: &LastApply, b: &LastApply) -> bool {
    a.run_id == b.run_id && a.outcome == b.outcome && a.version == b.version
}

fn seen_applies(state: &Path) -> Vec<LastApply> {
    portable_update::read_json(&state.join(SEEN_APPLY_FILE)).unwrap_or_default()
}

fn apply_seen(state: &Path, record: &LastApply) -> bool {
    seen_applies(state).iter().any(|seen| same_apply(seen, record))
}

fn remember_apply(state: &Path, record: &LastApply) {
    let mut seen = seen_applies(state);
    seen.retain(|old| !same_apply(old, record));
    seen.push(record.clone());
    let excess = seen.len().saturating_sub(SEEN_APPLY_LIMIT);
    seen.drain(..excess);
    let _ = std::fs::create_dir_all(state);
    let _ = portable_update::write_json(&state.join(SEEN_APPLY_FILE), &seen);
}

/// The record in the install folder that still describes this install and that
/// this account has not been shown. A success describes only the running
/// version, and a failure or deferral only a newer one.
fn unseen_system_apply(state: &Path, record: &Path, running: Version) -> Option<LastApply> {
    let last: LastApply = portable_update::read_json(record)?;
    let version = Version::parse(&last.version)?;
    let current = if last.outcome == Outcome::Installed {
        version == running
    } else {
        version > running
    };
    (current && !apply_seen(state, &last)).then_some(last)
}

/// A seen record no longer names its failed version, so a failure of a newer
/// version stays unseen until the failed record holds that version or a later
/// one.
fn remember_settled_apply(state: &Path, record: &LastApply, running: Version) {
    if record.outcome == Outcome::Failed {
        if let Some(version) = Version::parse(&record.version).filter(|v| *v > running) {
            let held = portable_update::read_json::<FailedRecord>(&state.join(system::FAILED_FILE))
                .and_then(|r| Version::parse(&r.version))
                .is_some_and(|recorded| recorded >= version);
            if !held {
                return;
            }
        }
    }
    remember_apply(state, record);
}

/// Takes the waiter's record from the state folder.
fn take_waiter_apply(state: &Path) -> Option<LastApply> {
    let path = state.join(system::LAST_APPLY_FILE);
    let record: LastApply = portable_update::read_json(&path)?;
    let _ = std::fs::remove_file(&path);
    if record.outcome != Outcome::Deferred && apply_seen(state, &record) {
        return None;
    }
    Some(record)
}

/// The app a restart trial committed reports its own success: SYSTEM and the
/// waiter write their records after this start can already have read them.
#[cfg_attr(not(windows), allow(dead_code))]
fn report_committed_trial(restored: &mut Restored, state: &Path, run_id: String, running: Version) {
    let record = LastApply {
        run_id,
        outcome: Outcome::Installed,
        version: running.to_string(),
        from_version: None,
    };
    restored.last = Some(LastApplyStatus { outcome: record.outcome, version: record.version.clone() });
    remember_apply(state, &record);
}

/// An account reads its waiter record at its next start, and another account
/// can apply in between, so versions decide which record is current. The
/// waiter result stays when it names a newer version. For the same version a
/// success in the install folder replaces it, and a failure there replaces a
/// deferral.
fn waiter_result_is_current(waiter: &LastApplyStatus, system: &LastApply) -> bool {
    let waiter_outcome = waiter.outcome;
    let (Some(waiter), Some(installed)) = (Version::parse(&waiter.version), Version::parse(&system.version)) else {
        return false;
    };
    if waiter != installed {
        return waiter > installed;
    }
    match system.outcome {
        Outcome::Installed => false,
        Outcome::Failed => waiter_outcome != Outcome::Deferred,
        _ => true,
    }
}

fn report_system_apply(restored: &mut Restored, state: &Path, record: &Path, running: Version) {
    let Some(system_last) = unseen_system_apply(state, record, running) else {
        return;
    };
    if restored.last.as_ref().is_some_and(|waiter| waiter_result_is_current(waiter, &system_last)) {
        remember_settled_apply(state, &system_last, running);
        return;
    }
    restored.last = Some(LastApplyStatus {
        outcome: system_last.outcome,
        version: system_last.version.clone(),
    });
    if system_last.outcome == Outcome::Failed {
        restored.failed = Version::parse(&system_last.version);
        let _ = std::fs::create_dir_all(state);
        let _ = settle_failed(&state.join(system::FAILED_FILE), restored.last.as_ref());
    }
    remember_settled_apply(state, &system_last, running);
}

/// Writes the failed record for a failed last apply of a newer version, and
/// removes a record that is no newer than the running version.
fn settle_failed(failed: &Path, last: Option<&LastApplyStatus>) -> Option<Version> {
    let failed_now = last
        .filter(|l| l.outcome == Outcome::Failed)
        .and_then(|l| newer(&l.version));
    if let Some(version) = failed_now {
        let _ = portable_update::write_json(failed, &FailedRecord { version: version.to_string() });
        return Some(version);
    }
    let recorded = portable_update::read_json::<FailedRecord>(failed).and_then(|r| newer(&r.version));
    if recorded.is_none() {
        let _ = std::fs::remove_file(failed);
    }
    recorded
}

/// Removes the failed record when it names `version`.
fn release_failed_in(failed: &Path, version: Version) {
    let recorded = portable_update::read_json::<FailedRecord>(failed).and_then(|r| Version::parse(&r.version));
    if recorded == Some(version) {
        let _ = std::fs::remove_file(failed);
    }
}

fn release_failed(app: &AppHandle, container: ContainerKind, version: Version) {
    if let Some((failed, _)) = failure_paths(app, container) {
        release_failed_in(&failed, version);
    }
}

/// An automatic prepare never takes the failed version. Each Install click
/// is one attempt: a failure records the version again, so no attempt
/// repeats without a click.
pub fn prepare_skipped(automatic: bool, failed: Option<Version>, offered: Version) -> bool {
    automatic && failed == Some(offered)
}

/// Sends the status to every workspace window by label.
pub fn publish(app: &AppHandle) {
    let status = app.state::<UpdateState>().status();
    for label in crate::app_windows::app_window_labels(app) {
        let _ = app.emit_to(label.as_str(), STATUS_EVENT, &status);
    }
}

// ── Check ─────────────────────────────────────────────────────────────────

async fn fetch_manifest() -> Result<Manifest, UpdateError> {
    let source = source::source().map_err(UpdateError::other)?;
    let bytes = crate::net::fetch_release_bytes(&source.manifest_url, &source.origins, MANIFEST_CAP)
        .await
        .map_err(from_release)?;
    parse_manifest(&bytes).map_err(UpdateError::other)
}

async fn check(app: AppHandle, automatic: bool) -> Result<Option<CheckResult>, UpdateError> {
    let state = app.state::<UpdateState>();
    let container = state.container();
    if state.refresh_policy() {
        publish(&app);
        return Err(UpdateError::new(FailureKind::Disabled, "Updates are turned off by policy"));
    }
    let mut waited_for_check = false;
    loop {
        let decision = {
            let mut inner = state.lock();
            decide_check_start(&mut inner, automatic, waited_for_check)
        };
        match decision {
            CheckStart::Start => break,
            CheckStart::WaitForRestore => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            CheckStart::WaitForCheck => {
                waited_for_check = true;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            CheckStart::Return(result) => return result,
        }
    }
    publish(&app);
    let manifest = match fetch_manifest().await {
        Ok(manifest) => manifest,
        Err(error) => {
            state.fail_check(&error);
            publish(&app);
            return Err(error);
        }
    };
    if manifest.version <= Version::running() {
        let mut inner = state.lock();
        if !check_may_settle(inner.phase, inner.working) {
            return Ok(None);
        }
        inner.phase = Phase::Idle;
        inner.version = None;
        inner.offer = None;
        drop(inner);
        publish(&app);
        return Ok(None);
    }
    let signature = container
        .artifact()
        .and_then(|artifact| manifest.signatures.get(artifact.manifest_key()).cloned());
    if let (Some(artifact), Some(encoded)) = (container.artifact(), signature.as_deref()) {
        if let Err(error) = verify_manifest_signature(encoded, artifact, manifest.version) {
            state.fail_check(&error);
            publish(&app);
            return Err(error);
        }
    }
    let installed_package = match installed_package_offer(&manifest, container, Version::running()) {
        Ok(package) => package,
        Err(error) => {
            state.fail_check(&error);
            publish(&app);
            return Err(error);
        }
    };
    let failed = failed_version(&app, container);
    let auto = {
        let mut inner = state.lock();
        inner.failed = failed;
        if !check_may_settle(inner.phase, inner.working) {
            // A download started, or a staged update was restored, while this
            // check ran. Its state is newer than this answer.
            return Ok(Some(CheckResult {
                version: manifest.version.to_string(),
            }));
        }
        inner.phase = Phase::Available;
        inner.version = Some(manifest.version);
        inner.offer = Some(Offer {
            version: manifest.version,
            signature: signature.clone(),
            installed_package,
        });
        auto_prepare_allowed(inner.policy, inner.prefs, container) && signature.is_some()
    };
    publish(&app);
    if auto {
        let _ = start_prepare(&app, true);
    }
    Ok(Some(CheckResult {
        version: manifest.version.to_string(),
    }))
}

/// A finished check may set the phase only while the phase is still
/// `Checking`. A download (`working`) or a restored staged update (`Ready`)
/// that began during the check owns the state.
fn check_may_settle(phase: Phase, working: bool) -> bool {
    phase == Phase::Checking && !working
}

enum CheckStart {
    Start,
    WaitForRestore,
    WaitForCheck,
    Return(Result<Option<CheckResult>, UpdateError>),
}

fn decide_check_start(inner: &mut Inner, automatic: bool, waited_for_check: bool) -> CheckStart {
    if inner.restoring {
        if automatic {
            defer_check(inner);
            return CheckStart::Return(Ok(None));
        }
        return CheckStart::WaitForRestore;
    }
    if automatic && !launch_check_allowed(inner.policy, inner.prefs) {
        return CheckStart::Return(Ok(None));
    }
    if waited_for_check && inner.phase != Phase::Checking {
        return CheckStart::Return(match inner.phase {
            Phase::Available | Phase::Downloading | Phase::Verifying | Phase::Ready => {
                Ok(inner.version.map(|v| CheckResult { version: v.to_string() }))
            }
            Phase::Failed => Err(UpdateError::new(
                inner.failure.unwrap_or(FailureKind::Other),
                "The update check failed while another check was running",
            )),
            _ => Ok(None),
        });
    }
    match inner.phase {
        Phase::Checking => {
            return if automatic { CheckStart::Return(Ok(None)) } else { CheckStart::WaitForCheck };
        }
        Phase::Downloading | Phase::Verifying | Phase::Ready => {
            return CheckStart::Return(Ok(inner.version.map(|v| CheckResult { version: v.to_string() })));
        }
        _ => {}
    }
    inner.phase = Phase::Checking;
    inner.failure = None;
    CheckStart::Start
}

fn defer_check(inner: &mut Inner) -> bool {
    if !inner.restoring {
        return false;
    }
    inner.deferred_check = Some(true);
    true
}

fn verify_manifest_signature(encoded: &str, artifact: Artifact, version: Version) -> Result<(), UpdateError> {
    let text = verify::signature_text(encoded).map_err(|m| UpdateError::new(FailureKind::Signature, m))?;
    let signature = verify::signature(&text).map_err(|m| UpdateError::new(FailureKind::Signature, m))?;
    verify::check_binding(&signature, &artifact.signed_name(version)).map_err(from_verify)
}

fn installed_package_offer(
    manifest: &Manifest, container: ContainerKind, running: Version,
) -> Result<Option<InstalledPackageOffer>, UpdateError> {
    if container != ContainerKind::Installed {
        return Ok(None);
    }
    let Some(uninstaller_signature) = manifest.signatures.get(Artifact::Uninstaller.manifest_key()).cloned() else {
        // A 175 app must use the installer to migrate to the new updater. A
        // 176+ app refuses a release missing staged-update assets instead of
        // silently bringing back an installer that can stall Restart now.
        if Version::parse(FIRST_STAGED_INSTALLED_UPDATE).is_some_and(|first| running >= first) {
            return Err(UpdateError::new(
                FailureKind::Signature,
                "This release is missing the signed assets required for background installed updates",
            ));
        }
        return Ok(None);
    };
    let portable_signature = manifest
        .signatures
        .get(Artifact::Portable.manifest_key())
        .cloned()
        .ok_or_else(|| UpdateError::new(FailureKind::Signature, "The release has no signed staged payload"))?;
    verify_manifest_signature(&portable_signature, Artifact::Portable, manifest.version)?;
    verify_manifest_signature(&uninstaller_signature, Artifact::Uninstaller, manifest.version)?;
    Ok(Some(InstalledPackageOffer { portable_signature, uninstaller_signature }))
}

// ── Prepare ───────────────────────────────────────────────────────────────

/// Rewrites the staged record with the stage's origin.
fn persist_origin(app: &AppHandle, staged: &Staged) {
    match staged {
        Staged::Installed {
            run_id,
            version,
            installer,
            automatic,
        } => {
            if let Ok(state) = state_dir(app) {
                let _ = portable_update::write_json(
                    &state.join(system::PENDING_RUN_FILE),
                    &PendingRun {
                        run_id: run_id.clone(),
                        version: version.to_string(),
                        installer: installer.clone(),
                        automatic: *automatic,
                    },
                );
            }
        }
        Staged::Portable { version, automatic } => {
            if let Ok(layout) = portable_layout() {
                let _ = portable_update::write_json(
                    &layout.staged_record,
                    &StagedRecord {
                        version: version.to_string(),
                        automatic: *automatic,
                    },
                );
            }
        }
        Staged::InstalledPrepared { run_id, automatic, .. } => {
            if let Ok(state) = state_dir(app) {
                let _ = portable_update::write_json(
                    &state.join("installed-stage-origin.json"),
                    &PreparedOrigin { run_id: run_id.clone(), automatic: *automatic },
                );
            }
        }
    }
}

/// A click on Install makes the current offer a clicked one, also when an
/// automatic download is running or already staged.
fn mark_clicked(app: &AppHandle) {
    let state = app.state::<UpdateState>();
    let changed = {
        let mut inner = state.lock();
        inner.clicked = true;
        match inner.staged.as_mut() {
            Some(staged) if staged.automatic() => {
                staged.set_automatic(false);
                Some(staged.clone())
            }
            _ => None,
        }
    };
    if let Some(staged) = changed {
        persist_origin(app, &staged);
    }
}

fn start_prepare(app: &AppHandle, automatic: bool) -> Result<(), UpdateError> {
    let state = app.state::<UpdateState>();
    let container = state.container();
    let policy = state.refresh_policy();
    if policy {
        return Err(UpdateError::new(FailureKind::Disabled, "Updates are turned off by policy"));
    }
    if !prepare_allowed(policy, container) {
        return Err(UpdateError::other("This copy of the app is updated by its package manager"));
    }
    let failed = failed_version(app, container);
    let offer = {
        let mut inner = state.lock();
        if inner.working || inner.phase == Phase::Ready {
            drop(inner);
            if !automatic {
                mark_clicked(app);
            }
            return Ok(());
        }
        let offer = inner.offer.clone().ok_or_else(|| UpdateError::other("No update is available"))?;
        if offer.signature.is_none() {
            return Err(UpdateError::other("The release carries no signed file for this copy of the app"));
        }
        inner.failed = failed;
        if prepare_skipped(automatic, failed, offer.version) {
            return Ok(());
        }
        inner.working = true;
        inner.clicked = !automatic;
        inner.phase = Phase::Downloading;
        inner.received = Some(0);
        inner.total = None;
        inner.failure = None;
        offer
    };
    publish(app);
    let worker = app.clone();
    std::thread::Builder::new()
        .name("update-download".to_string())
        .spawn(move || prepare_worker(worker, offer, container, automatic))
        .map(|_| ())
        .map_err(|e| {
            let error = UpdateError::other(format!("Cannot start the download: {e}"));
            app.state::<UpdateState>().fail(&error);
            publish(app);
            error
        })
}

fn prepare_worker(app: AppHandle, offer: Offer, container: ContainerKind, automatic: bool) {
    let _background = proc::Background::enter();
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| UpdateError::other(format!("Cannot start the download: {e}")))
        .and_then(|runtime| match container {
            ContainerKind::Installed => runtime.block_on(prepare_installed(&app, &offer, automatic)),
            ContainerKind::Portable => runtime.block_on(prepare_portable(&app, &offer, automatic)),
            ContainerKind::Unsupported => Err(UpdateError::other("Updates are not applied here")),
        });
    let state = app.state::<UpdateState>();
    match result {
        Ok(mut staged) => {
            let rewritten = {
                let mut inner = state.lock();
                let rewrite = inner.clicked && staged.automatic();
                if rewrite {
                    staged.set_automatic(false);
                }
                inner.phase = Phase::Ready;
                inner.version = Some(staged.version());
                inner.staged = Some(staged.clone());
                inner.working = false;
                if !staged.automatic() && inner.failed == Some(staged.version()) {
                    inner.failed = None;
                }
                rewrite.then_some(staged.clone())
            };
            if let Some(rewritten) = rewritten {
                persist_origin(&app, &rewritten);
            }
            if !staged.automatic() {
                release_failed(&app, container, staged.version());
            }
        }
        Err(error) => state.fail(&error),
    }
    publish(&app);
}

fn progress(app: &AppHandle, received: u64, total: Option<u64>) {
    let state = app.state::<UpdateState>();
    let due = {
        let mut inner = state.lock();
        inner.received = Some(received);
        inner.total = total;
        let due = inner.last_progress.map_or(true, |t| t.elapsed() >= PROGRESS_INTERVAL)
            || total == Some(received);
        if due {
            inner.last_progress = Some(Instant::now());
        }
        due
    };
    if due {
        publish(app);
    }
}

fn set_verifying(app: &AppHandle) {
    app.state::<UpdateState>().lock().phase = Phase::Verifying;
    publish(app);
}

fn admit_space(dir: &Path, need: u64) -> Result<(), String> {
    match proc::free_bytes(dir) {
        Some(free) if free < need.saturating_add(FREE_SPACE_MARGIN) => Err(format!(
            "The update needs {} MB free on the drive of {}",
            need.saturating_add(FREE_SPACE_MARGIN) / (1024 * 1024),
            dir.display()
        )),
        _ => Ok(()),
    }
}

struct Prepared {
    key: minisign_verify::PublicKey,
    signature: minisign_verify::Signature,
    signature_text: String,
    url: String,
    origins: crate::net::ReleaseOrigins,
}

fn prepared(offer: &Offer, artifact: Artifact) -> Result<Prepared, UpdateError> {
    let encoded = offer
        .signature
        .as_deref()
        .ok_or_else(|| UpdateError::other("The release carries no signature"))?;
    prepared_signature(offer.version, encoded, artifact)
}

fn prepared_signature(version: Version, encoded: &str, artifact: Artifact) -> Result<Prepared, UpdateError> {
    let source = source::source().map_err(UpdateError::other)?;
    let key = verify::public_key(&source.public_key).map_err(UpdateError::other)?;
    let signature_text =
        verify::signature_text(encoded).map_err(|m| UpdateError::new(FailureKind::Signature, m))?;
    let signature =
        verify::signature(&signature_text).map_err(|m| UpdateError::new(FailureKind::Signature, m))?;
    verify::check_binding(&signature, &artifact.signed_name(version)).map_err(from_verify)?;
    Ok(Prepared {
        key,
        signature,
        signature_text,
        url: source.asset_url(artifact, version),
        origins: source.origins,
    })
}

async fn download(app: &AppHandle, p: &Prepared, artifact: Artifact, part: &Path) -> Result<(), UpdateError> {
    let dir = part.parent().map(Path::to_path_buf).unwrap_or_default();
    let _ = std::fs::remove_file(part);
    crate::net::fetch_release_file(
        &p.url,
        &p.origins,
        part,
        artifact.cap(),
        |declared| admit_space(&dir, declared.unwrap_or(0)),
        |received, total| progress(app, received, total),
    )
    .await
    .map_err(from_release)?;
    Ok(())
}

fn inbox_accepts(inbox: &Path, run_id: &str) -> bool {
    let probe = inbox.join(format!("{run_id}.probe"));
    let created = std::fs::OpenOptions::new().write(true).create_new(true).open(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    created
}

async fn prepare_installed(app: &AppHandle, offer: &Offer, automatic: bool) -> Result<Staged, UpdateError> {
    if let Some(package) = &offer.installed_package {
        #[cfg(windows)]
        return prepare_installed_package(app, offer.version, package, automatic).await;
        #[cfg(not(windows))]
        return Err(UpdateError::other("Installed staged updates are available only on Windows"));
    }
    let artifact = Artifact::Installer;
    let p = prepared(offer, artifact)?;
    let state = state_dir(app)?;
    std::fs::create_dir_all(&state).map_err(|e| UpdateError::other(e.to_string()))?;
    let run_id = system::new_run_id();
    let inbox = system::machine_layout()
        .ok()
        .map(|layout| layout.inbox)
        .filter(|inbox| system::task_present() && inbox_accepts(inbox, &run_id));
    let dir = match inbox {
        Some(inbox) => inbox,
        None => {
            let local = state.join("download");
            let _ = std::fs::remove_dir_all(&local);
            std::fs::create_dir_all(&local).map_err(|e| UpdateError::other(e.to_string()))?;
            local
        }
    };
    let part = dir.join(format!("{run_id}.exe.part"));
    let installer = dir.join(format!("{run_id}.exe"));
    let signature_file = dir.join(format!("{run_id}.sig"));
    download(app, &p, artifact, &part).await?;
    set_verifying(app);
    let verified = verify::verify_file(&part, &p.signature, &p.key, &artifact.signed_name(offer.version))
        .map_err(from_verify)
        .and_then(|()| std::fs::write(&signature_file, &p.signature_text).map_err(|e| UpdateError::other(e.to_string())))
        .and_then(|()| std::fs::rename(&part, &installer).map_err(|e| UpdateError::other(e.to_string())))
        .and_then(|()| {
            portable_update::write_json(
                &state.join(system::PENDING_RUN_FILE),
                &PendingRun {
                    run_id: run_id.clone(),
                    version: offer.version.to_string(),
                    installer: installer.clone(),
                    automatic,
                },
            )
            .map_err(UpdateError::other)
        });
    if let Err(error) = verified {
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&installer);
        let _ = std::fs::remove_file(&signature_file);
        return Err(error);
    }
    Ok(Staged::Installed {
        run_id,
        version: offer.version,
        installer,
        automatic,
    })
}

#[cfg(windows)]
async fn prepare_installed_package(
    app: &AppHandle,
    version: Version,
    package: &InstalledPackageOffer,
    automatic: bool,
) -> Result<Staged, UpdateError> {
    let layout = system::machine_layout().map_err(UpdateError::other)?;
    let run_id = system::new_run_id();
    if !system::task_present() || !inbox_accepts(&layout.inbox, &run_id) {
        return Err(UpdateError::other("The SYSTEM updater is unavailable; the staged update could not be prepared"));
    }
    let portable = prepared_signature(version, &package.portable_signature, Artifact::Portable)?;
    let uninstaller = prepared_signature(version, &package.uninstaller_signature, Artifact::Uninstaller)?;
    let inbox = &layout.inbox;
    let zip_part = inbox.join(format!("{run_id}.zip.part"));
    let zip = inbox.join(format!("{run_id}.zip"));
    let zip_signature = inbox.join(format!("{run_id}.zip.sig"));
    let uninstaller_part = inbox.join(format!("{run_id}.uninstall.exe.part"));
    let uninstaller_file = inbox.join(format!("{run_id}.uninstall.exe"));
    let uninstaller_signature = inbox.join(format!("{run_id}.uninstall.sig"));
    let request_path = inbox.join(format!("{run_id}.prepare"));
    let cleanup = || {
        for path in [
            &zip_part,
            &zip,
            &zip_signature,
            &uninstaller_part,
            &uninstaller_file,
            &uninstaller_signature,
            &request_path,
        ] {
            let _ = std::fs::remove_file(path);
        }
    };

    let result = async {
        download(app, &portable, Artifact::Portable, &zip_part).await?;
        download(app, &uninstaller, Artifact::Uninstaller, &uninstaller_part).await?;
        set_verifying(app);
        verify::verify_file(&zip_part, &portable.signature, &portable.key, &Artifact::Portable.signed_name(version))
            .map_err(from_verify)?;
        verify::verify_file(
            &uninstaller_part,
            &uninstaller.signature,
            &uninstaller.key,
            &Artifact::Uninstaller.signed_name(version),
        )
        .map_err(from_verify)?;
        write_synced(&zip_signature, portable.signature_text.as_bytes())?;
        write_synced(&uninstaller_signature, uninstaller.signature_text.as_bytes())?;
        std::fs::rename(&zip_part, &zip).map_err(|e| UpdateError::other(e.to_string()))?;
        std::fs::rename(&uninstaller_part, &uninstaller_file).map_err(|e| UpdateError::other(e.to_string()))?;
        portable_update::write_json(
            &request_path,
            &system::PrepareRequest { run_id: run_id.clone(), version: version.to_string(), automatic },
        )
        .map_err(UpdateError::other)?;
        let since_ms = system::now_millis();
        system::run_task().map_err(UpdateError::other)?;
        match system::await_task_result(&layout, &run_id, since_ms) {
            Some(result) if result.outcome == system::Outcome::Prepared => Ok(()),
            Some(result) if result.outcome == system::Outcome::Failed => {
                let detail = result.diagnostic.map(|detail| format!(": {detail}")).unwrap_or_default();
                Err(UpdateError::other(format!("The SYSTEM updater could not prepare this release{detail}")))
            }
            Some(_) => Err(UpdateError::other("The SYSTEM updater returned an unexpected preparation result")),
            None => Err(UpdateError::other("The SYSTEM updater did not report a preparation result")),
        }
    }
    .await;

    if result.is_err() {
        cleanup();
    }
    result?;
    Ok(Staged::InstalledPrepared { run_id, version, automatic })
}

#[cfg(windows)]
fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), UpdateError> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| UpdateError::other(e.to_string()))?;
    use std::io::Write;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| UpdateError::other(e.to_string()))
}

async fn prepare_portable(app: &AppHandle, offer: &Offer, automatic: bool) -> Result<Staged, UpdateError> {
    let artifact = Artifact::Portable;
    let p = prepared(offer, artifact)?;
    let layout = portable_layout()?;
    if layout.swap_record.exists() {
        return Err(UpdateError::other("An earlier update is not finished"));
    }
    let io = |e: std::io::Error| UpdateError::other(e.to_string());
    let _ = std::fs::remove_dir_all(&layout.download);
    std::fs::create_dir_all(&layout.download).map_err(io)?;
    let part = layout.download.join(format!("{}.part", artifact.asset_name(offer.version)));
    download(app, &p, artifact, &part).await?;
    set_verifying(app);
    let outcome = (|| {
        verify::verify_file(&part, &p.signature, &p.key, &artifact.signed_name(offer.version))
            .map_err(from_verify)?;
        let _ = std::fs::remove_dir_all(&layout.staging);
        portable_update::extract(&part, &layout.staging, |plan| admit_space(&layout.dir, plan.total))
            .map_err(UpdateError::other)?;
        let _ = std::fs::remove_file(&layout.staged_record);
        let _ = std::fs::remove_dir_all(&layout.staged);
        portable_update::publish_folder(&layout.staging, &layout.staged, portable_update::STAGE_PUBLISH_PATIENCE)
            .map_err(io)?;
        portable_update::write_json(
            &layout.staged_record,
            &StagedRecord {
                version: offer.version.to_string(),
                automatic,
            },
        )
        .map_err(UpdateError::other)
    })();
    let _ = std::fs::remove_dir_all(&layout.download);
    if outcome.is_err() {
        let _ = std::fs::remove_dir_all(&layout.staging);
    }
    outcome.map(|()| Staged::Portable {
        version: offer.version,
        automatic,
    })
}

// ── Launch and exit ───────────────────────────────────────────────────────

fn take_last_apply(path: &Path) -> Option<LastApplyStatus> {
    let record: LastApply = portable_update::read_json(path)?;
    let _ = std::fs::remove_file(path);
    Some(LastApplyStatus {
        outcome: record.outcome,
        version: record.version,
    })
}

/// What a start finds: the outcome of the last apply, the failed version and
/// the staged update.
#[derive(Debug, Default, PartialEq, Eq)]
struct Restored {
    last: Option<LastApplyStatus>,
    failed: Option<Version>,
    staged: Option<Staged>,
}

fn restore_installed(app: &AppHandle) -> Restored {
    let Ok(state) = state_dir(app) else {
        return Restored::default();
    };
    let mut restored = restore_installed_in(&state);
    let Ok(exe) = std::env::current_exe() else { return restored };
    let Some(root) = exe.parent() else { return restored };
    let layout = Layout::new(root);
    report_system_apply(&mut restored, &state, &layout.last_apply, Version::running());
    #[cfg(windows)]
    if let Some(run_id) = system::trial_run_id() {
        report_committed_trial(&mut restored, &state, run_id, Version::running());
    }
    if restored.staged.is_some() { return restored; }
    if layout.swap_record.exists() { return restored; }
    let Some(mut record) = portable_update::read_json::<installed_stage::InstalledStageRecord>(&layout.staged_record) else {
        return restored;
    };
    let Some(version) = Version::parse(&record.version) else { return restored };
    if record.from_version != Version::running().to_string() {
        let _ = std::fs::remove_dir_all(&layout.staged);
        let _ = std::fs::remove_file(&layout.staged_record);
        return restored;
    }
    if !system::is_run_id(&record.run_id) || version <= Version::running() || Some(version) == restored.failed {
        return restored;
    }
    let verified = source::source().ok()
        .and_then(|s| verify::public_key(&s.public_key).ok())
        .is_some_and(|key| installed_stage::validate_signed_install_tree(&layout.staged, version, &key).is_ok());
    if !verified { return restored; }
    if let Some(origin) = portable_update::read_json::<PreparedOrigin>(&state.join("installed-stage-origin.json")) {
        if origin.run_id == record.run_id { record.automatic = origin.automatic; }
    }
    restored.staged = Some(Staged::InstalledPrepared { run_id: record.run_id, version, automatic: record.automatic });
    restored
}

/// A pending run of the failed version is removed with its installer pair,
/// which the fallback path leaves in place after a failed install.
fn restore_installed_in(state: &Path) -> Restored {
    restore_installed_in_for_version(state, Version::running())
}

fn restore_installed_in_for_version(state: &Path, running: Version) -> Restored {
    let _ = std::fs::remove_dir_all(state.join("waiter"));
    let _ = std::fs::remove_dir_all(state.join("fallback"));
    let taken = take_waiter_apply(state);
    let last = taken.as_ref().map(|r| LastApplyStatus { outcome: r.outcome, version: r.version.clone() });
    let failed = settle_failed(&state.join(system::FAILED_FILE), last.as_ref());
    if let Some(record) = &taken {
        remember_settled_apply(state, record, running);
    }
    let pending_path = state.join(system::PENDING_RUN_FILE);
    let pending: Option<PendingRun> = portable_update::read_json(&pending_path);
    let Some(pending) = pending else {
        let _ = std::fs::remove_dir_all(state.join("download"));
        return Restored { last, failed, staged: None };
    };
    if Version::parse(FIRST_STAGED_INSTALLED_UPDATE).is_some_and(|first| running >= first) {
        let _ = std::fs::remove_file(&pending.installer);
        let _ = std::fs::remove_file(pending.installer.with_extension("sig"));
        let _ = std::fs::remove_file(&pending_path);
        let _ = std::fs::remove_dir_all(state.join("download"));
        return Restored { last, failed, staged: None };
    }
    let version = Version::parse(&pending.version);
    let usable = system::is_run_id(&pending.run_id)
        && version.is_some_and(|v| v > Version::running() && Some(v) != failed)
        && pending.installer.is_file()
        && pending.installer.with_extension("sig").is_file();
    if !usable {
        let _ = std::fs::remove_file(&pending.installer);
        let _ = std::fs::remove_file(pending.installer.with_extension("sig"));
        let _ = std::fs::remove_file(&pending_path);
        let _ = std::fs::remove_dir_all(state.join("download"));
        return Restored { last, failed, staged: None };
    }
    Restored {
        last,
        failed,
        staged: version.map(|version| Staged::Installed {
            run_id: pending.run_id,
            version,
            installer: pending.installer,
            automatic: pending.automatic,
        }),
    }
}

fn restore_portable() -> Restored {
    let Ok(layout) = portable_layout() else {
        return Restored::default();
    };
    restore_portable_in(&layout)
}

/// Clears what an applied or abandoned portable update left. While a swap
/// record stands nothing is removed: the record needs `backup\`, `staged\`
/// and the helper. A rolled-back swap leaves `staged\` whole; it is removed
/// here when its version is the failed one.
fn restore_portable_in(layout: &Layout) -> Restored {
    if layout.swap_record.exists() {
        return Restored {
            failed: failed_version_in(&layout.failed, &layout.last_apply),
            ..Restored::default()
        };
    }
    let running = Version::running().to_string();
    if layout.started_marker(&running).is_file() && !layout.swap_record.exists() {
        let _ = std::fs::remove_dir_all(&layout.backup);
        let _ = std::fs::remove_file(layout.started_marker(&running));
    }
    let _ = std::fs::remove_dir_all(&layout.helper);
    let _ = std::fs::remove_dir_all(&layout.download);
    let _ = std::fs::remove_dir_all(&layout.staging);
    let last = take_last_apply(&layout.last_apply);
    let failed = settle_failed(&layout.failed, last.as_ref());
    let record: Option<StagedRecord> = portable_update::read_json(&layout.staged_record);
    let automatic = record.as_ref().map_or(true, |r| r.automatic);
    let version = record.and_then(|r| Version::parse(&r.version));
    let staged = match version {
        Some(version)
            if version > Version::running()
                && Some(version) != failed
                && layout.staged.join(portable_update::MAIN_EXE).is_file() =>
        {
            Some(Staged::Portable { version, automatic })
        }
        _ => {
            let _ = std::fs::remove_dir_all(&layout.staged);
            let _ = std::fs::remove_file(&layout.staged_record);
            None
        }
    };
    Restored { last, failed, staged }
}

/// Called once from setup: clears what an applied or abandoned update left,
/// reads the outcome of the last apply, and restores a staged update.
pub fn on_launch(app: &AppHandle) {
    let app = app.clone();
    app.state::<UpdateState>().lock().restoring = true;
    std::thread::spawn(move || {
        let state = app.state::<UpdateState>();
        state.refresh_policy();
        let Restored { last, failed, staged } = match state.container() {
            ContainerKind::Installed => restore_installed(&app),
            ContainerKind::Portable => restore_portable(),
            ContainerKind::Unsupported => Restored::default(),
        };
        let deferred_check = {
            let mut inner = state.lock();
            inner.last_apply = last;
            inner.failed = failed;
            if let Some(staged) = staged {
                if !inner.working && inner.phase != Phase::Ready {
                    inner.phase = Phase::Ready;
                    inner.version = Some(staged.version());
                    inner.staged = Some(staged);
                }
            }
            inner.restoring = false;
            inner.deferred_check.take()
        };
        publish(&app);
        if let Some(automatic) = deferred_check {
            let checker = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = check(checker, automatic).await;
            });
        }
        #[cfg(windows)]
        if matches!(state.container(), ContainerKind::Installed) {
            system::retry_size_registration_on_launch();
        }
    });
}

fn copy_runner(source: &Path, dir: &Path, name: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let target = dir.join(name);
    let _ = std::fs::remove_file(&target);
    std::fs::copy(source, &target).map_err(|e| format!("Cannot copy {}: {e}", source.display()))?;
    Ok(target)
}

/// Runs at the final exit, after the quit flow has closed every window. A
/// staged update starts its applier and this process ends; the applier waits
/// for it.
pub fn on_exit(app: &AppHandle) {
    let state = app.state::<UpdateState>();
    let container = state.container();
    let (staged, apply_automatically) = {
        let inner = state.lock();
        (inner.staged.clone(), inner.prefs.apply_automatically)
    };
    let policy = crate::commands::machine_policy_set("DisableAutoUpdate");
    let relaunch = state.relaunch.load(Ordering::SeqCst);
    let restart_requested_at_ms = if relaunch { state.relaunch_requested_at_ms.load(Ordering::SeqCst) } else { 0 };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(instdir) = exe.parent().map(Path::to_path_buf) else {
        return;
    };
    if !apply_at_exit_allowed(policy, container, staged.as_ref().map(Staged::origin), apply_automatically, relaunch) {
        if relaunch_without_applier(false, relaunch) {
            relaunch_now(app, &exe, &instdir);
        }
        return;
    }
    let started = match staged {
        Some(Staged::Installed {
            run_id,
            version,
            installer,
            ..
        }) => state_dir(app).map_err(|e| e.message).and_then(|state_dir| {
            let dir = state_dir.join("waiter").join(&run_id);
            let waiter = copy_runner(&exe, &dir, system::WAITER_EXE)?;
            let args = system::AwaitArgs {
                run_id,
                parent: std::process::id(),
                instdir: instdir.clone(),
                staged: installer,
                version: version.to_string(),
                state_dir,
                relaunch,
                prepared_stage: false,
                restart_requested_at_ms,
            };
            proc::spawn_detached(&waiter, &args.to_args(), &dir)
                .map(|_| ())
                .map_err(|e| e.to_string())
        }),
        Some(Staged::Portable { version, .. }) => {
            let layout = Layout::new(&instdir);
            copy_runner(
                &layout.staged.join(portable_update::MAIN_EXE),
                &layout.helper,
                portable_update::HELPER_EXE,
            )
            .and_then(|helper| {
                let args = cli::HelperArgs {
                    root: instdir.clone(),
                    parent: std::process::id(),
                    version: version.to_string(),
                    relaunch,
                };
                proc::spawn_detached(&helper, &args.to_args(), &layout.helper)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
        }
        Some(Staged::InstalledPrepared { run_id, version, .. }) => {
            let result = state_dir(app).and_then(|state_dir| {
                let machine = system::machine_layout().map_err(UpdateError::other)?;
                let request = machine.inbox.join(format!("{run_id}.apply"));
                portable_update::write_json(&request, &system::ApplyRequest {
                    run_id: run_id.clone(), version: version.to_string(),
                    requester: system::current_requester_identity().map_err(UpdateError::other)?,
                }).map_err(UpdateError::other)?;
                let dir = state_dir.join("waiter").join(&run_id);
                let waiter = copy_runner(&exe, &dir, system::WAITER_EXE).map_err(UpdateError::other)?;
                let args = system::AwaitArgs {
                    run_id,
                    parent: std::process::id(),
                    instdir: instdir.clone(),
                    staged: request,
                    version: version.to_string(),
                    state_dir,
                    relaunch,
                    prepared_stage: true,
                    restart_requested_at_ms,
                };
                proc::spawn_detached(&waiter, &args.to_args(), &dir).map(|_| ()).map_err(|e| UpdateError::other(e.to_string()))
            }).map_err(|e| e.message);
            result
        }
        None => Ok(()),
    };
    if relaunch_without_applier(started.is_ok(), relaunch) {
        relaunch_now(app, &exe, &instdir);
    }
}

/// Whether the exit restarts the app itself: Restart now was chosen and no
/// applier started that would relaunch it.
pub fn relaunch_without_applier(applier_started: bool, relaunch: bool) -> bool {
    relaunch && !applier_started
}

/// Starts this executable again. The single-instance lock is released first,
/// or the new process would hand its launch to this exiting one.
fn relaunch_now(app: &AppHandle, exe: &Path, dir: &Path) {
    app.cleanup_before_exit();
    let _ = proc::spawn_detached(exe, &[], dir);
}

// ── Commands ──────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn update_configure(app: AppHandle, prefs: Prefs) -> Result<UpdateStatus, UpdateError> {
    let state = app.state::<UpdateState>();
    let first = {
        let mut inner = state.lock();
        inner.prefs = prefs;
        !std::mem::replace(&mut inner.configured, true)
    };
    let policy = state.refresh_policy();
    if first && launch_check_allowed(policy, prefs) {
        let checker = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = check(checker, true).await;
        });
    }
    Ok(state.status())
}

#[tauri::command]
pub async fn update_status(app: AppHandle) -> Result<UpdateStatus, UpdateError> {
    let state = app.state::<UpdateState>();
    state.refresh_policy();
    Ok(state.status())
}

#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<Option<CheckResult>, UpdateError> {
    if !manual_check_allowed(app.state::<UpdateState>().refresh_policy()) {
        publish(&app);
        return Err(UpdateError::new(FailureKind::Disabled, "Updates are turned off by policy"));
    }
    check(app, false).await
}

/// `automatic` is true when the renderer prepares on the user's standing
/// preference rather than on an Install click.
#[tauri::command]
pub async fn update_prepare(app: AppHandle, automatic: Option<bool>) -> Result<UpdateStatus, UpdateError> {
    start_prepare(&app, automatic.unwrap_or(false))?;
    Ok(app.state::<UpdateState>().status())
}

/// Records that the quit sealed under `session_id` asked to relaunch into the
/// staged update. Nothing is recorded when no update is staged.
pub fn request_relaunch_for(app: &AppHandle, session_id: u64, requested_at_ms: u64) {
    let state = app.state::<UpdateState>();
    let staged = state.lock().staged.is_some();
    *state.relaunch_for.lock().unwrap_or_else(|p| p.into_inner()) = staged.then_some(session_id);
    state.relaunch_requested_at_ms.store(if staged { requested_at_ms } else { 0 }, Ordering::SeqCst);
}

#[tauri::command]
pub fn begin_update_restart_measurement(app: AppHandle, click_age_ms: u64) {
    // Capture against the Windows monotonic tick clock used by SYSTEM and the
    // candidate. The renderer supplies only how old its click event is.
    let clicked_at_ms = system::trial_clock_ms().saturating_sub(click_age_ms);
    app.state::<UpdateState>().record_restart_click(clicked_at_ms);
}

pub fn take_restart_click_time(app: &AppHandle) -> u64 {
    app.state::<UpdateState>().take_restart_click()
}

/// Drops the relaunch request of a cancelled quit.
pub fn forget_relaunch_for(app: &AppHandle, session_id: u64) {
    let state = app.state::<UpdateState>();
    let mut requested = state.relaunch_for.lock().unwrap_or_else(|p| p.into_inner());
    if *requested == Some(session_id) {
        *requested = None;
        state.relaunch_requested_at_ms.store(0, Ordering::SeqCst);
    }
}

/// Runs in the last window's close once the final exit is certain, just
/// before `QUITTING` is set. The relaunch is armed only for the quit that
/// holds the session seal, and only when the closing window names that quit.
pub fn arm_relaunch_at_exit(app: &AppHandle, closing_for: Option<u64>) {
    let state = app.state::<UpdateState>();
    let requested = *state.relaunch_for.lock().unwrap_or_else(|p| p.into_inner());
    let sealed = app.state::<crate::session::SessionState>().sealed_by();
    state.relaunch.store(relaunch_applies(requested, sealed, closing_for), Ordering::SeqCst);
}

#[tauri::command]
pub async fn update_open_release(app: AppHandle) -> Result<(), UpdateError> {
    crate::commands::open_releases_page(app).await.map_err(UpdateError::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_click_time_is_consumed_once() {
        let state = UpdateState::new();
        state.record_restart_click(1234);
        assert_eq!(state.take_restart_click(), 1234);
        assert_eq!(state.take_restart_click(), 0);
    }

    #[test]
    fn a_finished_check_settles_only_a_checking_phase() {
        assert!(check_may_settle(Phase::Checking, false));
        assert!(!check_may_settle(Phase::Checking, true));
        for phase in [Phase::Idle, Phase::Available, Phase::Downloading, Phase::Verifying, Phase::Ready, Phase::Failed] {
            assert!(!check_may_settle(phase, false), "{phase:?}");
        }
    }

    #[test]
    fn automatic_checks_defer_and_manual_checks_wait_during_restore() {
        let state = UpdateState::new();
        let mut inner = state.lock();
        inner.restoring = true;
        assert!(matches!(decide_check_start(&mut inner, false, false), CheckStart::WaitForRestore));
        assert_eq!(inner.deferred_check, None, "manual checks wait in their own request");
        assert!(defer_check(&mut inner));
        assert_eq!(inner.deferred_check, Some(true));
        assert!(defer_check(&mut inner));
        assert_eq!(inner.deferred_check, Some(true));
        inner.restoring = false;
        assert!(!defer_check(&mut inner));
        assert_eq!(inner.deferred_check.take(), Some(true));
    }

    #[test]
    fn manual_check_waits_for_an_in_flight_check_and_reads_its_final_state() {
        let state = UpdateState::new();
        let mut inner = state.lock();
        inner.phase = Phase::Available;
        inner.version = Some(Version::parse("2026.1203.999").unwrap());
        assert!(matches!(decide_check_start(&mut inner, false, false), CheckStart::Start));
        assert_eq!(inner.phase, Phase::Checking);
        assert_eq!(inner.version, Version::parse("2026.1203.999"), "the prior offer is still only cached UI state");

        // A concurrent manual request must not return that cached version as
        // the result of the fresh check. Automatic checks remain non-blocking.
        assert!(matches!(decide_check_start(&mut inner, false, false), CheckStart::WaitForCheck));
        assert!(matches!(decide_check_start(&mut inner, true, false), CheckStart::Return(Ok(None))));

        // Once the in-flight check settles with no offer, the waiting caller
        // reads the final state instead of the old Available value.
        inner.phase = Phase::Idle;
        inner.version = None;
        assert!(matches!(
            decide_check_start(&mut inner, false, true),
            CheckStart::Return(Ok(None))
        ));
    }

    const ON: Prefs = Prefs {
        check_on_launch: true,
        apply_automatically: true,
    };
    const OFF: Prefs = Prefs {
        check_on_launch: false,
        apply_automatically: false,
    };

    #[test]
    fn the_machine_policy_outranks_every_preference_and_every_trigger() {
        for prefs in [ON, OFF] {
            for container in [ContainerKind::Installed, ContainerKind::Portable, ContainerKind::Unsupported] {
                assert!(!launch_check_allowed(true, prefs));
                assert!(!manual_check_allowed(true));
                assert!(!auto_prepare_allowed(true, prefs, container));
                assert!(!prepare_allowed(true, container));
                for origin in [StageOrigin::Clicked, StageOrigin::Automatic] {
                    assert!(!apply_at_exit_allowed(true, container, Some(origin), true, true));
                }
            }
        }
    }

    #[test]
    fn preferences_decide_when_no_policy_is_set() {
        assert!(launch_check_allowed(false, ON));
        assert!(!launch_check_allowed(false, OFF));
        assert!(manual_check_allowed(false));
        assert!(auto_prepare_allowed(false, ON, ContainerKind::Installed));
        assert!(auto_prepare_allowed(false, ON, ContainerKind::Portable));
        assert!(!auto_prepare_allowed(false, OFF, ContainerKind::Installed));
        let check_only = Prefs {
            check_on_launch: true,
            apply_automatically: false,
        };
        assert!(launch_check_allowed(false, check_only));
        assert!(!auto_prepare_allowed(false, check_only, ContainerKind::Installed));
        assert!(prepare_allowed(false, ContainerKind::Installed));
    }

    #[test]
    fn an_unsupported_container_checks_but_never_downloads_or_applies() {
        assert!(launch_check_allowed(false, ON));
        assert!(!auto_prepare_allowed(false, ON, ContainerKind::Unsupported));
        assert!(!prepare_allowed(false, ContainerKind::Unsupported));
        assert!(!apply_at_exit_allowed(false, ContainerKind::Unsupported, Some(StageOrigin::Clicked), true, false));
        assert!(!apply_at_exit_allowed(false, ContainerKind::Installed, None, true, true));
        assert!(apply_at_exit_allowed(false, ContainerKind::Installed, Some(StageOrigin::Clicked), true, false));
    }

    #[test]
    fn an_automatic_stage_waits_once_automatic_install_is_turned_off() {
        let at_exit = |origin, apply_automatically, relaunch| {
            apply_at_exit_allowed(false, ContainerKind::Installed, Some(origin), apply_automatically, relaunch)
        };
        assert!(at_exit(StageOrigin::Automatic, true, false));
        assert!(!at_exit(StageOrigin::Automatic, false, false));
        assert!(at_exit(StageOrigin::Automatic, false, true), "Restart now is a click");
        assert!(at_exit(StageOrigin::Clicked, false, false), "a clicked install still applies");
        let record: PendingRun =
            serde_json::from_str(r#"{"runId":"x","version":"2026.1101.160","installer":"a"}"#).unwrap();
        assert!(record.automatic, "a record without an origin is held back too");
    }

    #[test]
    fn only_the_quit_that_holds_the_seal_relaunches() {
        assert!(relaunch_applies(Some(3), Some(3), Some(3)));
        assert!(!relaunch_applies(Some(3), None, Some(3)), "a cancelled quit lifted its seal");
        assert!(!relaunch_applies(Some(3), Some(4), Some(4)), "a later quit sealed the record");
        assert!(!relaunch_applies(None, Some(3), Some(3)));
        assert!(!relaunch_applies(None, None, None));
        assert!(
            !relaunch_applies(Some(3), Some(3), None),
            "a window created after the quit took its peers closes with no quit id"
        );
        assert!(!relaunch_applies(Some(3), Some(3), Some(2)), "a close for another quit");
    }

    #[test]
    fn the_manifest_supplies_a_strict_release_number_and_signatures_only() {
        let manifest = parse_manifest(include_bytes!("fixtures/latest156.json")).unwrap();
        assert_eq!(manifest.version.to_string(), "2026.1014.156");
        assert!(manifest.signatures.contains_key("windows-x86_64"));
        assert!(manifest.signatures.contains_key("windows-x86_64-nsis"));
        assert!(!manifest.signatures.contains_key("windows-x86_64-portable"));
        for bad in [
            &br#"{"version":"v2026.1014.156"}"#[..],
            br#"{"version":"2026.1014"}"#,
            br#"{"version":2026}"#,
            br#"{}"#,
            b"not json",
        ] {
            assert!(parse_manifest(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn staged_installed_updates_are_required_from_176_without_changing_175_migration() {
        let mut signatures = BTreeMap::new();
        signatures.insert(Artifact::Portable.manifest_key().to_string(), verify::fixtures::PORTABLE_SIG.to_string());
        let manifest = Manifest { version: Version::parse("2026.1101.160").unwrap(), signatures: signatures.clone() };
        assert!(installed_package_offer(&manifest, ContainerKind::Installed, Version::parse("2026.1129.175").unwrap())
            .unwrap().is_none());
        assert!(installed_package_offer(&manifest, ContainerKind::Portable, Version::parse("2026.1129.176").unwrap())
            .unwrap().is_none());
        let error = installed_package_offer(&manifest, ContainerKind::Installed, Version::parse("2026.1129.176").unwrap())
            .unwrap_err();
        assert_eq!(error.kind, FailureKind::Signature);

        signatures.insert(Artifact::Uninstaller.manifest_key().to_string(), verify::fixtures::PORTABLE_SIG.to_string());
        let manifest = Manifest { version: manifest.version, signatures };
        assert_eq!(
            installed_package_offer(&manifest, ContainerKind::Installed, Version::parse("2026.1129.176").unwrap())
                .unwrap_err().kind,
            FailureKind::Signature,
            "the portable signature cannot stand in for the versioned uninstaller signature"
        );
    }

    #[test]
    fn the_status_serializes_in_the_contract_shape() {
        let status = UpdateStatus {
            policy_disabled: false,
            container: ContainerKind::Installed,
            phase: Phase::Downloading,
            version: Some("2026.1101.160".to_string()),
            received: Some(10),
            total: Some(100),
            failure: None,
            last_apply: Some(LastApplyStatus {
                outcome: Outcome::Deferred,
                version: "2026.1101.160".to_string(),
            }),
            failed_version: Some("2026.1031.159".to_string()),
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({
                "policyDisabled": false,
                "container": "installed",
                "phase": "downloading",
                "version": "2026.1101.160",
                "received": 10,
                "total": 100,
                "lastApply": { "outcome": "deferred", "version": "2026.1101.160" },
                "failedVersion": "2026.1031.159"
            })
        );
        let idle = UpdateStatus {
            policy_disabled: true,
            container: ContainerKind::Unsupported,
            phase: Phase::Failed,
            version: None,
            received: None,
            total: None,
            failure: Some(FailureKind::Disabled),
            last_apply: None,
            failed_version: None,
        };
        assert_eq!(
            serde_json::to_value(&idle).unwrap(),
            serde_json::json!({
                "policyDisabled": true,
                "container": "unsupported",
                "phase": "failed",
                "failure": "disabled"
            })
        );
        assert_eq!(
            serde_json::to_value(UpdateError::new(FailureKind::Network, "x")).unwrap(),
            serde_json::json!({ "kind": "network", "message": "x" })
        );
    }

    #[test]
    fn preferences_read_the_renderer_spelling() {
        let prefs: Prefs =
            serde_json::from_str(r#"{"checkOnLaunch":false,"applyAutomatically":true}"#).unwrap();
        assert_eq!(
            prefs,
            Prefs {
                check_on_launch: false,
                apply_automatically: true
            }
        );
    }

    #[test]
    fn the_exit_hook_runs_only_after_the_quit_flow() {
        let lib = include_str!("../lib.rs");
        let exit = &lib[lib.find("if let RunEvent::Exit = &event {").expect("the exit branch")..];
        let hook = exit.find("updates::on_exit(").expect("the update exit hook");
        assert!(exit[..hook].contains("QUITTING.load(Ordering::SeqCst)"));
    }

    #[test]
    fn the_relaunch_is_armed_only_where_the_final_exit_is_certain() {
        let commands = include_str!("../commands.rs");
        let body = |name: &str| {
            let start = commands.find(name).expect(name);
            let end = commands[start + 1..].find("\n#[tauri::command]").map_or(commands.len(), |e| start + 1 + e);
            &commands[start..end]
        };
        let close = body("pub async fn close_window(");
        assert!(close.contains("session_id: Option<u64>"), "the close names the quit it belongs to");
        let arm = "crate::updates::arm_relaunch_at_exit(&app, session_id);";
        assert_eq!(close.matches(arm).count(), 1);
        let armed = close.find(arm).unwrap();
        let quitting = close.find("crate::QUITTING.store(true").expect("the final exit");
        let aborted = close.find("return Ok(CloseOutcome::Aborted);").expect("the aborted teardown");
        assert!(aborted < armed && armed < quitting, "armed after every early return, before the exit");
        let quit = body("pub async fn request_quit(");
        assert!(quit.contains("relaunch: Option<bool>"));
        assert!(quit.contains("crate::updates::request_relaunch_for(&app, session_id, requested_at_ms);"));
        assert!(body("pub async fn quit_cancelled(").contains("crate::updates::forget_relaunch_for(&app, session_id);"));
        let module = include_str!("mod.rs");
        let tests = module.find("#[cfg(test)]").expect("the tests");
        assert_eq!(module[..tests].matches(".relaunch.store(").count(), 1, "only the exit arms the relaunch");
    }

    #[test]
    fn a_standing_swap_record_keeps_every_portable_update_file() {
        let temp = tempfile::tempdir().unwrap();
        let layout = Layout::new(temp.path());
        for dir in [&layout.helper, &layout.download, &layout.staging, &layout.staged, &layout.backup] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(layout.staged.join(portable_update::MAIN_EXE), "new").unwrap();
        std::fs::write(&layout.staged_record, r#"{"version":"2026.1101.160"}"#).unwrap();
        std::fs::write(layout.started_marker(&Version::running().to_string()), "").unwrap();
        std::fs::write(&layout.swap_record, "{}").unwrap();
        assert_eq!(restore_portable_in(&layout), Restored::default());
        for path in [&layout.helper, &layout.download, &layout.staging, &layout.staged, &layout.backup, &layout.staged_record] {
            assert!(path.exists(), "{} was removed", path.display());
        }
        let module = include_str!("mod.rs");
        let prepare = &module[module.find("async fn prepare_portable(").unwrap()..];
        let guard = prepare.find("if layout.swap_record.exists() {").expect("the prepare guard");
        assert!(guard < prepare.find("remove_dir_all").unwrap(), "the guard runs before any removal");
    }

    #[test]
    fn restart_now_restarts_the_app_when_no_applier_starts() {
        assert!(relaunch_without_applier(false, true));
        assert!(!relaunch_without_applier(true, true), "the applier relaunches");
        assert!(!relaunch_without_applier(false, false));
        let module = include_str!("mod.rs");
        let exit = &module[module.find("pub fn on_exit(").unwrap()..module.find("pub fn relaunch_without_applier(").unwrap()];
        assert!(exit.contains("if relaunch_without_applier(started.is_ok(), relaunch) {"));
        assert!(!exit.contains("return;
            };
            let args"), "a failed copy falls through to the restart");
    }

    const FAILED_V: &str = "2099.1101.160";
    const NEWER_V: &str = "2099.1108.161";

    fn last_apply(path: &Path, outcome: Outcome, version: &str) {
        portable_update::write_json(
            path,
            &LastApply {
                run_id: String::new(),
                outcome,
                version: version.to_string(),
                from_version: None,
            },
        )
        .unwrap();
    }

    fn staged_portable(version: &str) -> (tempfile::TempDir, Layout) {
        let temp = tempfile::tempdir().unwrap();
        let layout = Layout::new(temp.path());
        std::fs::create_dir_all(&layout.staged).unwrap();
        std::fs::write(layout.staged.join(portable_update::MAIN_EXE), "new").unwrap();
        portable_update::write_json(
            &layout.staged_record,
            &StagedRecord {
                version: version.to_string(),
                automatic: true,
            },
        )
        .unwrap();
        (temp, layout)
    }

    fn system_start(state: &Path, record: &Path, running: &str) -> Restored {
        let mut restored = Restored::default();
        report_system_apply(&mut restored, state, record, Version::parse(running).unwrap());
        restored
    }

    #[test]
    fn a_system_apply_record_that_stays_in_place_is_reported_once() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let record = temp.path().join("last-apply.json");
        last_apply(&record, Outcome::Installed, FAILED_V);
        let first = system_start(&state, &record, FAILED_V);
        assert_eq!(first.last.map(|l| l.version), Some(FAILED_V.to_string()));
        assert!(record.exists(), "the account cannot remove it");
        assert_eq!(system_start(&state, &record, FAILED_V).last, None);
        last_apply(&record, Outcome::Installed, NEWER_V);
        let next = system_start(&state, &record, NEWER_V);
        assert_eq!(next.last.map(|l| l.version), Some(NEWER_V.to_string()));
    }

    #[test]
    fn a_system_success_record_of_another_version_is_not_reported() {
        let temp = tempfile::tempdir().unwrap();
        let record = temp.path().join("last-apply.json");
        last_apply(&record, Outcome::Installed, FAILED_V);
        assert_eq!(system_start(temp.path(), &record, NEWER_V).last, None);
        assert!(!temp.path().join(SEEN_APPLY_FILE).exists());
    }

    #[test]
    fn a_seen_system_failure_does_not_return_after_a_click_lifts_it() {
        let temp = tempfile::tempdir().unwrap();
        let record = temp.path().join("last-apply.json");
        let failed = temp.path().join(system::FAILED_FILE);
        let running = Version::parse("2099.1001.159").unwrap();
        last_apply(&record, Outcome::Failed, FAILED_V);
        assert_eq!(
            failed_installed_version_in(temp.path(), &failed, &record, running),
            Version::parse(FAILED_V),
            "a failure that no start has read still counts"
        );
        let first = system_start(temp.path(), &record, "2099.1001.159");
        assert_eq!(first.failed, Version::parse(FAILED_V));
        assert_eq!(system_start(temp.path(), &record, "2099.1001.159").last, None);
        assert_eq!(failed_installed_version_in(temp.path(), &failed, &record, running), Version::parse(FAILED_V));
        release_failed_in(&failed, Version::parse(FAILED_V).unwrap());
        assert_eq!(failed_installed_version_in(temp.path(), &failed, &record, running), None);
    }

    fn apply_record(path: &Path, run_id: &str, version: &str, from_version: Option<&str>) {
        portable_update::write_json(
            path,
            &LastApply {
                run_id: run_id.to_string(),
                outcome: Outcome::Installed,
                version: version.to_string(),
                from_version: from_version.map(str::to_string),
            },
        )
        .unwrap();
    }

    fn installed_start(state: &Path, record: &Path, trial_run: Option<&str>) -> Option<String> {
        let running = Version::parse(FAILED_V).unwrap();
        let mut restored = restore_installed_in_for_version(state, running);
        report_system_apply(&mut restored, state, record, running);
        if let Some(run_id) = trial_run {
            report_committed_trial(&mut restored, state, run_id.to_string(), running);
        }
        restored.last.map(|l| l.version)
    }

    #[test]
    fn a_committed_trial_reports_its_success_once_before_either_record_exists() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let record = temp.path().join("last-apply.json");
        apply_record(&record, "earlier", "2099.1001.159", Some("2099.901.158"));
        assert_eq!(installed_start(&state, &record, Some("run")), Some(FAILED_V.to_string()));
        apply_record(&record, "run", FAILED_V, Some("2099.1001.159"));
        apply_record(&state.join(system::LAST_APPLY_FILE), "run", FAILED_V, None);
        assert_eq!(installed_start(&state, &record, None), None);
        assert!(!state.join(system::LAST_APPLY_FILE).exists());
    }

    #[test]
    fn the_system_and_waiter_records_of_one_apply_report_once() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let record = temp.path().join("last-apply.json");
        apply_record(&record, "run", FAILED_V, Some("2099.1001.159"));
        assert_eq!(installed_start(&state, &record, None), Some(FAILED_V.to_string()));
        apply_record(&state.join(system::LAST_APPLY_FILE), "run", FAILED_V, None);
        assert_eq!(installed_start(&state, &record, None), None);

        let other = temp.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        apply_record(&other.join(system::LAST_APPLY_FILE), "run", FAILED_V, None);
        assert_eq!(installed_start(&other, &record, None), Some(FAILED_V.to_string()));
        assert_eq!(installed_start(&other, &record, None), None);
    }

    fn waiter_record(state: &Path, run_id: &str, outcome: Outcome, version: &str) {
        std::fs::create_dir_all(state).unwrap();
        portable_update::write_json(
            &state.join(system::LAST_APPLY_FILE),
            &LastApply { run_id: run_id.to_string(), outcome, version: version.to_string(), from_version: None },
        )
        .unwrap();
    }

    fn start_below(state: &Path, record: &Path) -> Restored {
        let running = Version::parse("2099.1001.159").unwrap();
        let mut restored = restore_installed_in_for_version(state, running);
        report_system_apply(&mut restored, state, record, running);
        restored
    }

    #[test]
    fn a_newer_waiter_failure_is_not_replaced_by_an_older_install_folder_record() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let record = temp.path().join("last-apply.json");
        let failed = state.join(system::FAILED_FILE);
        last_apply(&record, Outcome::Failed, FAILED_V);
        for seen_before in [true, false] {
            let _ = std::fs::remove_dir_all(&state);
            std::fs::create_dir_all(&state).unwrap();
            if seen_before {
                assert!(start_below(&state, &record).last.is_some());
            }
            waiter_record(&state, "later", Outcome::Failed, NEWER_V);
            let restored = start_below(&state, &record);
            assert_eq!(restored.last.map(|l| l.version), Some(NEWER_V.to_string()));
            assert_eq!(restored.failed, Version::parse(NEWER_V));
            assert_eq!(
                portable_update::read_json::<FailedRecord>(&failed).map(|r| r.version),
                Some(NEWER_V.to_string())
            );
            assert_eq!(start_below(&state, &record).last, None);
        }
    }

    #[test]
    fn a_later_success_of_the_same_version_replaces_an_unread_waiter_failure() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let record = temp.path().join("last-apply.json");
        apply_record(&record, "other-account", FAILED_V, None);
        waiter_record(&state, "mine", Outcome::Failed, FAILED_V);
        assert_eq!(installed_start(&state, &record, None), Some(FAILED_V.to_string()));
        assert!(seen_applies(&state).iter().any(|seen| seen.outcome == Outcome::Installed));
    }

    #[test]
    fn a_newer_install_folder_failure_replaces_an_unread_waiter_failure() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let record = temp.path().join("last-apply.json");
        last_apply(&record, Outcome::Failed, NEWER_V);
        waiter_record(&state, "mine", Outcome::Failed, FAILED_V);
        let restored = start_below(&state, &record);
        assert_eq!(restored.last.map(|l| l.version), Some(NEWER_V.to_string()));
        assert_eq!(restored.failed, Version::parse(NEWER_V));
        assert_eq!(
            portable_update::read_json::<FailedRecord>(&state.join(system::FAILED_FILE)).map(|r| r.version),
            Some(NEWER_V.to_string())
        );
    }

    #[test]
    fn a_later_failure_of_a_deferred_version_replaces_the_unread_deferral() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let record = temp.path().join("last-apply.json");
        last_apply(&record, Outcome::Failed, FAILED_V);
        waiter_record(&state, "mine", Outcome::Deferred, FAILED_V);
        let restored = start_below(&state, &record);
        assert_eq!(restored.last.map(|l| l.outcome), Some(Outcome::Failed));
        assert_eq!(
            portable_update::read_json::<FailedRecord>(&state.join(system::FAILED_FILE)).map(|r| r.version),
            Some(FAILED_V.to_string())
        );
    }

    #[test]
    fn a_failure_the_account_cannot_record_stays_unseen() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let record = temp.path().join("last-apply.json");
        std::fs::create_dir_all(state.join(system::FAILED_FILE)).unwrap();
        last_apply(&record, Outcome::Failed, FAILED_V);
        assert!(start_below(&state, &record).last.is_some());
        assert!(!state.join(SEEN_APPLY_FILE).exists());
        let running = Version::parse("2099.1001.159").unwrap();
        assert_eq!(
            failed_installed_version_in(&state, &state.join(system::FAILED_FILE), &record, running),
            Version::parse(FAILED_V)
        );
    }

    #[test]
    fn a_waiter_failure_the_account_cannot_record_keeps_the_install_folder_record_unseen() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let record = temp.path().join("last-apply.json");
        let failed = state.join(system::FAILED_FILE);
        std::fs::create_dir_all(&failed).unwrap();
        last_apply(&record, Outcome::Failed, FAILED_V);
        let shared: LastApply = portable_update::read_json(&record).unwrap();
        waiter_record(&state, &shared.run_id, Outcome::Failed, FAILED_V);
        assert!(start_below(&state, &record).last.is_some());
        assert!(!state.join(SEEN_APPLY_FILE).exists());
        let running = Version::parse("2099.1001.159").unwrap();
        assert_eq!(failed_installed_version_in(&state, &failed, &record, running), Version::parse(FAILED_V));
        std::fs::remove_dir(&failed).unwrap();
        assert!(start_below(&state, &record).last.is_some());
        assert_eq!(start_below(&state, &record).last, None);
        assert_eq!(failed_installed_version_in(&state, &failed, &record, running), Version::parse(FAILED_V));
    }

    #[test]
    fn each_deferral_of_one_staged_run_is_reported() {
        let temp = tempfile::tempdir().unwrap();
        let record = temp.path().join("last-apply.json");
        for _ in 0..2 {
            waiter_record(temp.path(), "run", Outcome::Deferred, FAILED_V);
            let restored = start_below(temp.path(), &record);
            assert_eq!(restored.last.map(|l| l.outcome), Some(Outcome::Deferred));
        }
    }

    #[test]
    fn the_remembered_applies_are_bounded() {
        let temp = tempfile::tempdir().unwrap();
        for run in 0..SEEN_APPLY_LIMIT + 3 {
            remember_apply(temp.path(), &LastApply {
                run_id: run.to_string(), outcome: Outcome::Installed,
                version: FAILED_V.to_string(), from_version: None,
            });
        }
        let seen = seen_applies(temp.path());
        assert_eq!(seen.len(), SEEN_APPLY_LIMIT);
        assert_eq!(seen[0].run_id, "3");
    }

    #[test]
    fn a_failed_portable_apply_is_recorded_once_and_its_stage_is_removed() {
        let (_temp, layout) = staged_portable(FAILED_V);
        last_apply(&layout.last_apply, Outcome::Failed, FAILED_V);
        let first = restore_portable_in(&layout);
        assert_eq!(first.last.map(|l| l.outcome), Some(Outcome::Failed));
        assert_eq!(first.failed, Version::parse(FAILED_V));
        assert_eq!(first.staged, None, "the failed version is not applied at the next exit");
        assert!(!layout.staged.exists() && !layout.staged_record.exists());
        let second = restore_portable_in(&layout);
        assert_eq!(second.last, None, "the failure is reported once");
        assert_eq!(second.failed, Version::parse(FAILED_V), "the record survives later starts");
    }

    #[test]
    fn a_deferred_portable_apply_stays_staged_for_the_next_exit() {
        let (_temp, layout) = staged_portable(FAILED_V);
        last_apply(&layout.last_apply, Outcome::Deferred, FAILED_V);
        let restored = restore_portable_in(&layout);
        assert_eq!(restored.failed, None);
        assert!(matches!(restored.staged, Some(Staged::Portable { version, .. }) if Some(version) == Version::parse(FAILED_V)));
    }

    #[test]
    fn a_version_newer_than_the_failed_one_stays_staged() {
        let (_temp, layout) = staged_portable(NEWER_V);
        portable_update::write_json(&layout.failed, &FailedRecord { version: FAILED_V.to_string() }).unwrap();
        let restored = restore_portable_in(&layout);
        assert_eq!(restored.failed, Version::parse(FAILED_V));
        assert!(matches!(restored.staged, Some(Staged::Portable { version, .. }) if Some(version) == Version::parse(NEWER_V)));
    }

    fn pending_installed(state: &Path, version: &str) -> PathBuf {
        let download = state.join("download");
        std::fs::create_dir_all(&download).unwrap();
        let run_id = system::new_run_id();
        let installer = download.join(format!("{run_id}.exe"));
        std::fs::write(&installer, "installer").unwrap();
        std::fs::write(installer.with_extension("sig"), "sig").unwrap();
        portable_update::write_json(
            &state.join(system::PENDING_RUN_FILE),
            &PendingRun {
                run_id,
                version: version.to_string(),
                installer: installer.clone(),
                automatic: true,
            },
        )
        .unwrap();
        installer
    }

    #[test]
    fn a_failed_system_install_removes_its_pending_run_and_installer_pair() {
        let temp = tempfile::tempdir().unwrap();
        let installer = pending_installed(temp.path(), FAILED_V);
        last_apply(&temp.path().join(system::LAST_APPLY_FILE), Outcome::Failed, FAILED_V);
        let legacy = Version::parse("2026.1129.175").unwrap();
        let first = restore_installed_in_for_version(temp.path(), legacy);
        assert_eq!(first.last.map(|l| l.outcome), Some(Outcome::Failed));
        assert_eq!(first.failed, Version::parse(FAILED_V));
        assert_eq!(first.staged, None);
        assert!(!installer.exists() && !installer.with_extension("sig").exists());
        assert!(!temp.path().join(system::PENDING_RUN_FILE).exists());
        let second = restore_installed_in_for_version(temp.path(), legacy);
        assert_eq!(second.last, None);
        assert_eq!(second.failed, Version::parse(FAILED_V));
    }

    #[test]
    fn a_deferred_system_install_stays_pending_for_the_next_exit() {
        let temp = tempfile::tempdir().unwrap();
        let installer = pending_installed(temp.path(), FAILED_V);
        last_apply(&temp.path().join(system::LAST_APPLY_FILE), Outcome::Deferred, FAILED_V);
        let legacy = Version::parse("2026.1129.175").unwrap();
        let restored = restore_installed_in_for_version(temp.path(), legacy);
        assert_eq!(restored.failed, None);
        assert!(matches!(restored.staged, Some(Staged::Installed { installer: ref i, .. }) if *i == installer));
    }

    #[test]
    fn staged_update_versions_discard_queued_legacy_installers() {
        let temp = tempfile::tempdir().unwrap();
        let installer = pending_installed(temp.path(), NEWER_V);
        let running = Version::parse(FIRST_STAGED_INSTALLED_UPDATE).unwrap();

        let restored = restore_installed_in_for_version(temp.path(), running);

        assert_eq!(restored.staged, None);
        assert!(!installer.exists() && !installer.with_extension("sig").exists());
        assert!(!temp.path().join(system::PENDING_RUN_FILE).exists());
    }

    #[test]
    fn only_an_install_click_prepares_the_failed_version() {
        let failed = Version::parse(FAILED_V);
        let newer = Version::parse(NEWER_V).unwrap();
        assert!(prepare_skipped(true, failed, failed.unwrap()));
        assert!(!prepare_skipped(false, failed, failed.unwrap()), "a click retries");
        assert!(!prepare_skipped(true, failed, newer), "a newer version prepares normally");
        assert!(!prepare_skipped(true, None, newer));

        let temp = tempfile::tempdir().unwrap();
        let record = temp.path().join(system::FAILED_FILE);
        let last = temp.path().join(system::LAST_APPLY_FILE);
        last_apply(&last, Outcome::Failed, FAILED_V);
        assert_eq!(failed_version_in(&record, &last), failed, "an unread failure already counts");
        std::fs::remove_file(&last).unwrap();
        portable_update::write_json(&record, &FailedRecord { version: FAILED_V.to_string() }).unwrap();
        release_failed_in(&record, newer);
        assert_eq!(failed_version_in(&record, &last), failed, "another version keeps the record");
        release_failed_in(&record, failed.unwrap());
        assert_eq!(failed_version_in(&record, &last), None, "a clicked stage lifts the record");

        portable_update::write_json(&record, &FailedRecord { version: Version::running().to_string() }).unwrap();
        assert_eq!(settle_failed(&record, None), None);
        assert!(!record.exists(), "a record no newer than the running version is removed");
    }

    #[test]
    fn every_update_command_is_registered() {
        let lib = include_str!("../lib.rs");
        for command in [
            "updates::update_configure,",
            "updates::update_status,",
            "updates::update_check,",
            "updates::update_prepare,",
            "updates::update_open_release,",
        ] {
            assert!(lib.contains(command), "{command} is not registered");
        }
        assert!(lib.contains(".manage(updates::UpdateState::new())"));
        assert!(!lib.contains("updates::update_restart"), "no command arms a relaunch on its own");
    }
}
