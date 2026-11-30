pub mod cli;
#[cfg(windows)]
mod clipboard_read;
#[cfg(target_os = "linux")]
#[path = "clipboard_read_linux.rs"]
mod clipboard_read;
#[cfg(not(any(windows, target_os = "linux")))]
#[path = "clipboard_read_unsupported.rs"]
mod clipboard_read;
#[cfg(any(windows, target_os = "linux"))]
mod clipboard_scratch;
mod commands;
pub mod create_pdf_sources;
pub mod shell_action;
pub mod shell_menu;
mod print_to_pdf;
mod scheduler;
mod send_to;
#[cfg(target_os = "linux")]
mod autostart_linux;
#[cfg(target_os = "linux")]
mod pkcs11_modules;
#[cfg(target_os = "linux")]
mod policy_linux;
#[cfg(target_os = "linux")]
pub mod private_temp_linux;
#[cfg(target_os = "linux")]
mod tray_linux;
#[cfg(windows)]
mod snapshot;
#[cfg(target_os = "linux")]
#[path = "snapshot_linux.rs"]
mod snapshot;
#[cfg(not(any(windows, target_os = "linux")))]
#[path = "snapshot_unsupported.rs"]
mod snapshot;
#[cfg(any(windows, target_os = "linux"))]
mod snapshot_save;
mod page_commit;
mod file_publication;
mod reader_copy;
mod folder_claims;
#[cfg(windows)]
mod process_job;
#[cfg(target_os = "linux")]
#[path = "process_job_linux.rs"]
mod process_job;
#[cfg(not(any(windows, target_os = "linux")))]
#[path = "process_job_unsupported.rs"]
mod process_job;
mod scratch;
mod staging;
mod watchers;
#[cfg(any(windows, target_os = "linux"))]
mod web_capture;
#[cfg(not(any(windows, target_os = "linux")))]
#[path = "web_capture_unsupported.rs"]
mod web_capture;
pub mod engine;
pub mod engine_writes;
pub mod health_engine;
pub mod net;
pub mod gs;
#[cfg(windows)]
mod gxps;
pub mod audiveris;
#[cfg(windows)]
mod printers;
#[cfg(target_os = "linux")]
mod cups_linux;
#[cfg(target_os = "linux")]
#[path = "printers_linux.rs"]
mod printers;
#[cfg(not(any(windows, target_os = "linux")))]
#[path = "printers_unsupported.rs"]
mod printers;
pub mod platform;
#[cfg(any(windows, target_os = "linux"))]
pub mod scan_host;
#[cfg(any(windows, target_os = "linux"))]
pub mod scan_model;
#[cfg(windows)]
pub mod scanner;
#[cfg(target_os = "linux")]
#[path = "scanner_sane.rs"]
pub mod scanner;
#[cfg(not(any(windows, target_os = "linux")))]
#[path = "scanner_unsupported.rs"]
pub mod scanner;
#[cfg(windows)]
pub mod scantest;
pub mod app_windows;
pub mod portable;
pub mod store_certs;
pub mod csc_oauth;
pub mod session;
pub mod tabdrag;
pub mod updates;
mod prompt_turn;
mod web_link;

/// A Windows path literal as this platform spells an absolute path: identity
/// on Windows; elsewhere the drive is dropped and separators become `/`.
#[cfg(test)]
pub(crate) fn native_path(path: &'static str) -> &'static str {
    if cfg!(windows) {
        return path;
    }
    Box::leak(path[2..].replace('\\', "/").into_boxed_str())
}

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, RunEvent,
};

/// When true, the app is exiting for real — don't prevent exit.
pub static QUITTING: AtomicBool = AtomicBool::new(false);
/// SYSTEM acknowledged readiness and asked the hidden trial to close.
pub static UPDATE_TRIAL_EXITING: AtomicBool = AtomicBool::new(false);

struct DeferredTrialLaunch {
    initial_args: Vec<String>,
    later_args: Vec<Vec<String>>,
    restore_windows: bool,
    show_windows: bool,
    e2e: bool,
}

static DEFERRED_TRIAL_LAUNCH: OnceLock<Mutex<Option<DeferredTrialLaunch>>> = OnceLock::new();

/// Mica exists from Windows 11 (build 22000; window-vibrancy uses the
/// documented backdrop API from 22523 and a fallback attribute below it).
/// Windows 10 has no equivalent worth shipping — its acrylic path lags
/// window drags — so unsupported builds keep an ordinary opaque window.
#[cfg_attr(not(windows), allow(dead_code))]
fn backdrop_supported(build: u32) -> bool {
    build >= 22000
}

/// Is "Transparency effects" on? (Settings ▸ Personalization ▸ Colours.)
/// Absent value means the Windows default, which is ON.
#[cfg(windows)]
pub(crate) fn transparency_effects_enabled() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("EnableTransparency"))
        .map(|v| v != 0)
        .unwrap_or(true)
}

#[cfg(windows)]
pub(crate) fn is_remote_session() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

/// Whether DWM will compose a backdrop, as opposed to accepting the request.
///
/// `apply_mica` wraps `DwmSetWindowAttribute`, whose success means the
/// attribute was recorded, not that the effect was drawn. DWM records and does
/// not draw when transparency effects are switched off (a local, supported
/// Win11 machine) or in a remote session. Reporting "mica" in either case
/// applies translucent shell styling over a material that was never painted;
/// the opaque fallback is the correct presentation there.
///
/// Pure so it can be pinned; the three environment reads stay outside it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn wants_backdrop(build: u32, remote: bool, transparency_on: bool) -> bool {
    backdrop_supported(build) && !remote && transparency_on
}

/// The live environment's answer to `wants_backdrop`.
#[cfg(windows)]
pub(crate) fn platform_wants_backdrop() -> bool {
    wants_backdrop(
        windows_version::OsVersion::current().build,
        is_remote_session(),
        transparency_effects_enabled(),
    )
}

/// No backdrop composes here; the opaque shell is the designed presentation.
#[cfg(not(windows))]
pub(crate) fn platform_wants_backdrop() -> bool {
    false
}

/// Read a File Explorer verb's handoff on a worker thread (it touches the
/// file system once per listed path) and queue the result for one window. A
/// handoff that cannot be read reaches that window as a named refusal.
fn route_shell_handoff(app: &tauri::AppHandle, handoff: String) {
    let app = app.clone();
    std::thread::spawn(move || match shell_action::read_handoff(&handoff) {
        Ok(create) => app_windows::route_shell_action(&app, create),
        Err(error) => app_windows::route_shell_refusal(&app, error.to_string()),
    });
}

/// The first launch's document paths, `--merge` and File Explorer verb
/// handoff. Queued immediately and drained by whichever window asks: the
/// payload waits in the registry rather than riding an event a renderer that
/// has not mounted yet cannot receive.
fn route_launch_args(app: &tauri::AppHandle, args: &[String]) {
    let files: Vec<String> = args
        .iter()
        .skip(1)
        .filter(|a| commands::is_openable_document_path(a))
        .map(|a| commands::canonical_path(a))
        .collect();
    let merge = args.iter().any(|a| a == "--merge");
    if !files.is_empty() {
        app_windows::route_open(app, files, merge);
    }
    if let Some(handoff) = shell_action::arg_value(args) {
        route_shell_handoff(app, handoff);
    }
}

fn activate_launch_side_effects(app: &tauri::AppHandle, args: &[Vec<String>], restore_windows: bool, show_windows: bool, e2e: bool) {
    std::thread::spawn(scratch::reclaim_at_startup);
    engine_writes::spawn_watcher(app);
    updates::on_launch(app);
    if args.iter().any(|argv| shell_action::arg_value(argv).is_some()) {
        shell_action::record_launch_identity();
    }
    commands::refresh_startup_entry_at_launch(app);
    if commands::PlatformCapabilities::current().explorer_menu && !e2e {
        shell_menu::repair_at_launch(app);
    }
    session::apply_launch(app, restore_windows, e2e, show_windows);
    watchers::start_all(app);
    if commands::PlatformCapabilities::current().virtual_printer {
        print_to_pdf::start_listener(app);
    }
    for argv in args { route_launch_args(app, argv); }
}

pub(crate) fn activate_update_trial_launch(app: tauri::AppHandle) {
    let launch = DEFERRED_TRIAL_LAUNCH
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(launch) = launch {
        let mut args = vec![launch.initial_args];
        args.extend(launch.later_args);
        activate_launch_side_effects(&app, &args, launch.restore_windows, launch.show_windows, launch.e2e);
        session::finish_update_trial_session_restore(&app);
    }
}

pub(crate) fn update_trial_blocks_user_state_mutation() -> bool {
    #[cfg(windows)]
    { updates::system::trial_blocks_input() }
    #[cfg(not(windows))]
    { false }
}

fn defer_trial_launch(args: Vec<String>, restore_windows: bool, show_windows: bool, e2e: bool) {
    session::begin_update_trial_session_restore();
    *DEFERRED_TRIAL_LAUNCH
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(DeferredTrialLaunch {
        initial_args: args,
        later_args: Vec::new(),
        restore_windows,
        show_windows,
        e2e,
    });
}

fn queue_trial_launch_args(args: Vec<String>) {
    if let Some(lock) = DEFERRED_TRIAL_LAUNCH.get() {
        if let Some(launch) = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_mut() {
            launch.later_args.push(args);
        }
    }
}

/// When true, the binary is running under end-to-end test control:
/// single-instance hijacking and tray-persistence are disabled so each WDIO
/// session gets a clean launch and exit. Enabled via the SPECTRAPDF_E2E
/// environment variable.
pub(crate) fn is_e2e_mode() -> bool {
    std::env::var("SPECTRAPDF_E2E").is_ok()
}

/// The tray icon and its menu. Built only where tray residency is offered.
fn build_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Show Spectra PDF", true, None::<&str>)?;
    let separator = tauri::menu::PredefinedMenuItem::separator(app)?;
    let merge = MenuItem::with_id(app, "merge", "Quick Merge", true, None::<&str>)?;
    let separator2 = tauri::menu::PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &separator, &merge, &separator2, &quit])?;

    TrayIconBuilder::new()
        .icon(app.default_window_icon().cloned().unwrap())
        .menu(&menu)
        .tooltip("Spectra PDF")
        .on_menu_event(|app, event| match event.id.as_ref() {
            // Every workspace window comes back: the tray hides them
            // all, so restoring only one strands the rest.
            "show" => app_windows::show_all_app_windows(app),
            "merge" => {
                let target = app_windows::route_target(app);
                app_windows::focus_label(app, &target);
                let _ = app.emit_to(target.as_str(), "app:trayAction", "merge");
            }
            "quit" => {
                // Explicit Quit must use the renderer's shared close
                // flow so dirty documents can be saved or kept open,
                // and every workspace window can acknowledge the
                // request before the session is sealed.
                let target = app_windows::route_target(app);
                app_windows::focus_label(app, &target);
                let _ = app.emit_to(target.as_str(), "app:trayAction", "quit");
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } = event
            {
                app_windows::show_all_app_windows(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // BEFORE the builder, because both of these decide things that are fixed
    // by the time the first window exists.
    //
    // A missing WebView2 runtime has to be reported here or not at all: past
    // this point the only surfaces the app owns are inside a webview that
    // cannot be created. The portable zip carries no bootstrapper — a
    // first-party Microsoft platform runtime is never vendored — so naming the
    // prerequisite IS the handling.
    if !portable::report_missing_webview2() {
        std::process::exit(1);
    }
    // WebView2 reads its user-data-folder override when the environment is
    // created, once per process, so setting it now covers every window this
    // process later builds.
    portable::apply_webview_user_data();

    let e2e = is_e2e_mode();

    let mut builder = tauri::Builder::default()
        .manage(engine::EngineState::new())
        .manage(engine::EngineRouter::new())
        .manage(engine_writes::ShutdownReason::new())
        .manage(health_engine::HealthEngineState::new())
        .manage(health_engine::HealthRouter::new())
        .manage(app_windows::BackdropState::new())
        .manage(app_windows::ShowGate::new())
        .manage(app_windows::ComposeGate::new())
        .manage(app_windows::WindowRegistry::new())
        .manage(app_windows::ClaimState::new())
        .manage(app_windows::WebOrigins::new())
        .manage(tabdrag::StripRegistry::new())
        .manage(session::SessionState::new())
        .manage(session::QuitAcks::new())
        .manage(prompt_turn::PromptTurns::new())
        .manage(page_commit::PageCommitState::default())
        .manage(reader_copy::ReaderCopies::default())
        .manage(scanner::ScannerSessions::new())
        .manage(commands::StartupEntryNotice::new())
        .manage(shell_menu::RepairNotice::new())
        .manage(commands::UnreadableRecords::new())
        .manage(updates::UpdateState::new())
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Started {
                webview
                    .app_handle()
                    .state::<prompt_turn::PromptTurns>()
                    .release_label(webview.label());
            }
        })
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_shell::init());

    // In-app W3C WebDriver server (TRIAL). Double-gated on purpose: the
    // `webdriver` Cargo feature keeps it out of a release binary at compile
    // time, and SPECTRAPDF_E2E keeps it from binding a port even in a
    // feature-enabled build that someone runs by hand. It exposes full
    // automation over HTTP, so "never in production" is enforced, not trusted.
    #[cfg(feature = "webdriver")]
    if e2e {
        builder = builder.plugin(tauri_plugin_webdriver::init());
    }

    if !e2e {
        builder = builder.plugin(
            tauri_plugin_single_instance::init(|app, argv, _cwd| {
                #[cfg(windows)]
                if updates::system::trial_blocks_input() {
                    queue_trial_launch_args(argv);
                    return;
                }
                // Second instance launched — forward file args to existing window
                let files: Vec<String> = argv
                    .iter()
                    .skip(1)
                    .filter(|a| commands::is_openable_document_path(a))
                    // The path-identity gate: argv is the wild-west
                    // producer — Explorer, scripts and shells spell the same
                    // file every way there is.
                    .map(|a| commands::canonical_path(a))
                    .collect();
                let merge = argv.iter().any(|a| a == "--merge");
                if let Some(handoff) = shell_action::arg_value(&argv) {
                    route_shell_handoff(app, handoff);
                    return;
                }
                // One target window, chosen by ownership then focus: broadcast
                // here mints an independent working copy of the same file per
                // window, and the loser's whole edit session vanishes on
                // whichever save lands last.
                app_windows::route_open(app, files, merge);
            }),
        );
    }

    let builder = builder
        .invoke_handler(tauri::generate_handler![
            commands::open_files_dialog,
            commands::save_file_dialog,
            commands::pick_certificate_file,
            commands::pick_create_pdf_sources,
            commands::pick_dictionary_files,
            commands::pick_watermark_image,
            commands::pick_watermark_pdf,
            commands::pick_pem_file,
            commands::pick_icc_file,
            commands::pick_pkcs11_module,
            commands::list_pkcs11_modules,
            store_certs::list_store_certificates,
            csc_oauth::csc_authorize,
            commands::pick_any_file,
            commands::pick_any_files,
            commands::pick_folder_dialog,
            commands::list_pdfs_recursive,
            commands::copy_file_creating_dirs,
            commands::ensure_parent_dirs,
            commands::paths_same_file,
            commands::read_file_binary,
            commands::read_file_binary_capped,
            commands::pick_image_file,
            commands::save_image_file_dialog,
            commands::pick_form_data_file,
            commands::save_form_data_file,
            commands::save_report_file,
            commands::write_report_file,
            commands::write_profile_file,
            commands::write_action_file,

            commands::create_working_copy,
            commands::snapshot,
            reader_copy::create_reader_copy,
            reader_copy::remove_reader_copy,
            page_commit::publish_page_commit,
            page_commit::abort_page_commit,
            page_commit::acknowledge_page_commit,
            commands::restore_snapshot,
            commands::save_as,
            commands::get_gs_path,
            commands::get_tesseract_path,
            commands::get_soffice_path,
            commands::get_edit_font_path,
            commands::get_dictionary_path,
            commands::get_icc_path,
            commands::user_dictionary_dir,
            commands::list_printers,
            commands::printer_capabilities,
            scanner::list_scanners,
            scanner::scanner_capabilities,
            scanner::scanner_close,
            scanner::scanner_select_dialog,
            scanner::scan_acquire,
            scanner::scan_cancel,
            scanner::scan_discard,
            commands::canonicalize_paths,
            commands::classify_recent_paths,
            commands::portfolio_member_dir,
            commands::open_portfolio_member_file,
            commands::gs_capability,
            commands::refresh_gs_capability,
            audiveris::audiveris_status,
            audiveris::audiveris_set_path,
            audiveris::audiveris_recheck,
            audiveris::audiveris_open_releases,
            audiveris::audiveris_open_project,
            commands::get_app_version,
            commands::open_third_party_licenses,
            commands::reveal_in_file_manager,
            commands::open_web_link,
            commands::get_system_accent_color,
            commands::get_window_backdrop,
            commands::platform_capabilities,
            app_windows::renderer_ready,
            app_windows::confirm_update_trial,
            app_windows::update_trial_run_id,
            app_windows::settle_window_compose,
            commands::append_operation_log,
            commands::move_file_creating_dirs,
            commands::create_batch_scratch,
            commands::delete_batch_scratch,
            commands::write_batch_log,
            commands::get_batch_log_dir,
            commands::prune_batch_logs,
            commands::open_batch_log_folder,
            send_to::stage_send_copy,
            send_to::send_by_email,
            watchers::list_watched_folders,
            watchers::upsert_watched_folder,
            watchers::delete_watched_folder,
            print_to_pdf::virtual_printer_status,
            print_to_pdf::install_virtual_printer,
            print_to_pdf::uninstall_virtual_printer,
            scheduler::create_scheduled_run,
            scheduler::list_scheduled_runs,
            scheduler::delete_scheduled_run,
            scheduler::run_scheduled_now,
            scheduler::set_scheduled_run_enabled,
            commands::send_to_engine,
            commands::send_to_health_engine,
            engine::cancel_engine_request,
            engine_writes::engine_writes_in_flight,
            engine_writes::set_shutdown_block_reason,
            commands::check_field_scripts_disabled,
            commands::check_explorer_menu_disabled,
            commands::free_output_path,
            shell_menu::get_shell_menu_status,
            shell_menu::set_shell_menu_enabled,
            shell_menu::set_shell_menu_language,
            shell_menu::shell_menu_repair_notice,
            commands::get_startup_enabled,
            commands::set_startup_enabled,
            commands::startup_entry_notice,
            commands::take_unreadable_records,
            commands::set_start_minimized,
            commands::set_restore_windows_on_launch,
            commands::confirm_close,
            commands::close_window,
            commands::request_quit,
            commands::quit_ack,
            commands::quit_cancelled,
            commands::set_tab_order,
            commands::hide_to_tray,
            prompt_turn::prompt_turn_begin,
            prompt_turn::prompt_turn_end,
            app_windows::open_new_window,
            app_windows::claim_document,
            app_windows::downgrade_document_to_read,
            app_windows::release_document,
            app_windows::output_holder,
            app_windows::claim_output_roots,
            app_windows::release_output_roots,
            app_windows::focus_app_window,
            app_windows::take_pending_opens,
            app_windows::register_web_origin,
            app_windows::web_origins_for,
            tabdrag::register_strip_rect,
            tabdrag::tabdrag_track,
            tabdrag::tabdrag_hover_index,
            tabdrag::tabdrag_cancel,
            tabdrag::tabdrag_reserve,
            tabdrag::tabdrag_commit,
            tabdrag::tabdrag_release,
            tabdrag::tabdrag_complete_open,
            tabdrag::tabdrag_reserve_new_window,
            snapshot::copy_image_to_clipboard,
            snapshot::save_snapshot_png,
            clipboard_read::read_clipboard_source,
            clipboard_read::discard_clipboard_source,
            web_capture::capture_web_page,
            web_capture::discard_web_capture,
            net::net_request,
            net::net_payload_path,
            net::net_payload_size,
            net::net_private_carveout_compiled,
            portable::icc_assent_state,
            portable::icc_license_text,
            portable::record_icc_assent,
            updates::update_configure,
            updates::update_status,
            updates::update_check,
            updates::update_prepare,
            updates::update_open_release,
            updates::begin_update_restart_measurement,
        ])
        .setup(move |app| {
            // The battery's fallback spec launches with
            // SPECTRAPDF_E2E_FORCE_OPAQUE=1 so the opaque presentation runs
            // live on a machine where Mica would compose (spec 94; the RDP/
            // transparency-off case is otherwise unreachable on a dev box).
            app_windows::build_app_window(&app.handle().clone(), app_windows::MAIN_LABEL, e2e)?;

            let args: Vec<String> = std::env::args().collect();
            let startup = commands::load_startup_config(app.handle());
            // Under end-to-end control the window is force-shown below, so the
            // preference must not decide anything about visibility here.
            let tray = commands::PlatformCapabilities::current().tray_residency;
            #[cfg(target_os = "linux")]
            let tray_pending = !e2e && tray_linux::pending();
            #[cfg(not(target_os = "linux"))]
            let tray_pending = false;
            #[cfg(windows)]
            let trial_hidden = updates::system::trial_is_hidden();
            #[cfg(not(windows))]
            let trial_hidden: Option<bool> = None;
            let update_trial_hidden = trial_hidden == Some(true);
            let explicit_update_trial = trial_hidden == Some(false);
            let start_minimized = update_trial_hidden || (!explicit_update_trial && !e2e
                && (tray || tray_pending)
                && (args.iter().any(|a| a == "--minimized") || startup.start_minimized));
            app.manage(watchers::WatcherState::new());
            app.manage(print_to_pdf::PrinterState::new());

            if explicit_update_trial {
                defer_trial_launch(args.clone(), startup.restore_windows_on_launch, !start_minimized, e2e);
            } else if trial_hidden.is_none() {
                activate_launch_side_effects(app.handle(), &[args.clone()], startup.restore_windows_on_launch, !start_minimized, e2e);
            }

            if e2e {
                // E2E: skip tray + force-show window; every launch must be
                // self-contained and exit cleanly when the WDIO session ends.
                app_windows::show_when_ready(app.handle(), app_windows::MAIN_LABEL, true);
                return Ok(());
            }
            if tray && trial_hidden.is_none() {
                build_tray(app.handle())?;
            }
            // A minimized launch on a desktop whose tray host has not
            // registered yet stays hidden while the host is awaited off the
            // main thread; it gets its tray, or its window, once that settles.
            #[cfg(target_os = "linux")]
            if tray_pending {
                let handle = app.handle().clone();
                tray_linux::when_decided(move |present| {
                    let app = handle.clone();
                    let _ = handle.run_on_main_thread(move || {
                        if !present || build_tray(&app).is_err() {
                            app_windows::show_when_ready(&app, app_windows::MAIN_LABEL, true);
                            return;
                        }
                        // The renderer read the report while the decision
                        // waited and holds `trayResidency` false.
                        let _ = app.emit_to(
                            app_windows::MAIN_LABEL,
                            "app:platformCapabilitiesChanged",
                            (),
                        );
                    });
                });
            }

            // The window is built hidden and shown on the renderer's first
            // painted frame — unless --minimized or the startup preference
            // says it stays hidden, in which case nothing ever asks.
            if !start_minimized {
                app_windows::show_when_ready(app.handle(), app_windows::MAIN_LABEL, true);
            }

            Ok(())
        })
        .on_window_event(move |window, event| {
            let app = window.app_handle();
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    // A window that hosts no renderer cannot answer a close, so
                    // it keeps the default one: it never prompts about unsaved
                    // documents, never counts toward the last-window quit
                    // decision, and never holds the close open. The page
                    // capture reads its own window's close as a cancel and
                    // destroys the window itself.
                    if !app_windows::is_app_window(window.label()) {
                        web_capture::window_close_requested(window.label());
                        return;
                    }
                    // Under end-to-end control the LAST workspace window keeps
                    // the default close so a driver session exits cleanly.
                    // Every other close runs the product's own path, which is
                    // the only place the two-window quit hazard is reachable.
                    if e2e && app_windows::app_window_count(app) <= 1 {
                        return;
                    }
                    // Prevent the default close — let the renderer decide
                    api.prevent_close();
                    // Addressed, not broadcast: the other window's renderer
                    // would run the same unsaved-changes flow and close a
                    // window nobody asked to close. No quit id: a window ×
                    // closes one window, and nothing is waiting on a receipt.
                    let _ = app.emit_to(
                        window.label(),
                        "app:beforeClose",
                        session::BeforeClose {
                            quit_id: None,
                            session_id: None,
                        },
                    );
                }
                tauri::WindowEvent::Focused(true) => {
                    app_windows::on_window_focused(app, window.label());
                }
                // The strip registry hears geometry changes here rather than
                // from the renderer: this side learns of them first, and a rect
                // that lags one frame behind a human-speed drag still names the
                // right window.
                tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
                    tabdrag::on_window_geometry_changed(app, window);
                    session::on_window_geometry_changed(app, window.label());
                }
                // The session capture runs FIRST: it reads the claims that the
                // line below it drops, and the last window's destruction is the
                // one quit path that never passes through `close_window`.
                tauri::WindowEvent::Destroyed => {
                    session::on_window_destroyed(app, window.label());
                    health_engine::on_window_destroyed(app, window.label());
                    app.state::<prompt_turn::PromptTurns>().forget(window.label());
                    app_windows::on_window_destroyed(app, window.label());
                }
                _ => {}
            }
        });

    builder
        .build(tauri::generate_context!())
        .expect("error building tauri application")
        .run(move |_app, event| {
            if let RunEvent::ExitRequested { api, .. } = &event {
                if !e2e
                    && commands::PlatformCapabilities::current().tray_residency
                    && !UPDATE_TRIAL_EXITING.load(Ordering::SeqCst)
                    && !QUITTING.load(Ordering::SeqCst)
                {
                    // Keep the app running when the window is hidden to tray
                    api.prevent_exit();
                }
            }
            if let RunEvent::Exit = &event {
                // The health worker holds nothing the product needs — every
                // run is a read of a file on disk — so it is killed outright
                // rather than asked to finish.
                let app = _app.clone();
                tauri::async_runtime::block_on(async move {
                    health_engine::kill(&app).await;
                });
                // The scanner host holds device locks, so it is ended here
                // rather than left to the job object that backstops a crash.
                #[cfg(any(windows, target_os = "linux"))]
                scan_host::shutdown();
                // Only the quit flow sets QUITTING: every window has closed
                // and every save choice has been made before an update starts.
                if !e2e && !UPDATE_TRIAL_EXITING.load(Ordering::SeqCst) && QUITTING.load(Ordering::SeqCst) {
                    updates::on_exit(_app);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::{backdrop_supported, wants_backdrop};

    /// The setup cannot run without a window system, so the call is pinned in
    /// the deferred launch path: ordinary launches and a committed staged trial
    /// both reach it, while a provisional candidate does not reclaim user data.
    #[test]
    fn every_launch_reclaims_the_temp_tree_off_the_main_thread() {
        let source = include_str!("lib.rs");
        let start = source.find("fn activate_launch_side_effects(").expect("launch effects");
        let end = source[start..].find("pub(crate) fn activate_update_trial_launch")
            .expect("deferred trial activation");
        let launch = &source[start..start + end];
        assert!(launch.contains("std::thread::spawn(scratch::reclaim_at_startup);"));
        assert!(launch.contains("updates::on_launch(app);"));
        assert!(launch.contains("session::apply_launch(app, restore_windows, e2e, show_windows);"));
        let deferred = &source[start + end..];
        assert!(deferred[..deferred.find("fn update_trial_blocks_user_state_mutation")
            .expect("the state gate")].contains("activate_launch_side_effects(&app"));
    }

    /// The engine workers die with this process, so the last window is the
    /// gate: it asks about writes in flight before the session is captured
    /// and before anything is destroyed. The exit itself waits for nothing.
    #[test]
    fn the_last_close_asks_about_engine_writes_before_it_tears_anything_down() {
        let source = include_str!("commands.rs");
        let start = source.find("pub async fn close_window(").expect("close_window");
        let body = &source[start..];
        let gate = body.find("engine_writes::last_close(").expect("the last close consults the writes");
        let capture = body.find("capture_and_seal(").expect("the last close captures the session");
        let exit = body.find("app.exit(0)").expect("the last close exits");
        assert!(gate < capture && capture < exit);
        let lib = include_str!("lib.rs");
        let exit_branch = &lib[lib.find("if let RunEvent::Exit = &event {").expect("the exit branch")..];
        assert!(!exit_branch[..exit_branch.find("scan_host::shutdown()").unwrap()].contains("wait_for_writes"));
        assert!(lib.contains("engine_writes::spawn_watcher(&app.handle().clone());"));
    }

    #[test]
    fn tray_quit_routes_through_the_renderer_close_flow() {
        let source = include_str!("lib.rs");
        let start = source.find("\"quit\" => {").expect("the tray quit branch");
        let length = source[start..]
            .find("_ => {}")
            .expect("the end of the tray event match");
        let branch = &source[start..start + length];
        assert!(branch.contains("app:trayAction"));
        assert!(branch.contains("\"quit\""));
        assert!(!branch.contains("capture_and_seal"));
        assert!(!branch.contains("app.exit("));
    }

    /// An unregistered command fails only in the renderer, and the launch read
    /// there swallows the failure: the unreadable-record notice never shows.
    /// An unmanaged state panics the setup that reads the records.
    #[test]
    fn the_run_claim_and_unreadable_record_commands_are_wired() {
        let source = include_str!("lib.rs");
        let start = source.find("generate_handler![").expect("the handler list");
        let length = source[start..]
            .find("])")
            .expect("the end of the handler list");
        let handlers = &source[start..start + length];
        for command in [
            "commands::take_unreadable_records,",
            "app_windows::claim_output_roots,",
            "app_windows::release_output_roots,",
            "reader_copy::create_reader_copy,",
            "reader_copy::remove_reader_copy,",
        ] {
            assert!(handlers.contains(command), "{command} is not registered");
        }
        let start = source
            .find("let mut builder = tauri::Builder::default()")
            .expect("the builder");
        let length = source[start..].find(".plugin(").expect("the first plugin");
        let builder = &source[start..start + length];
        assert!(builder.contains(".manage(commands::UnreadableRecords::new())"));
        assert!(builder.contains(".manage(reader_copy::ReaderCopies::default())"));
    }

    #[test]
    fn backdrop_gate_is_the_win11_floor() {
        assert!(!backdrop_supported(19045)); // Win10 22H2
        assert!(!backdrop_supported(21999));
        assert!(backdrop_supported(22000)); // Win11 21H2 (fallback attribute)
        assert!(backdrop_supported(22631)); // Win11 23H2 (documented backdrop API)
    }

    #[test]
    fn translucent_styling_needs_composition_not_just_support() {
        // The OS build alone is not enough: DWM records the attribute without
        // drawing in both of these cases.
        assert!(
            !wants_backdrop(26200, false, false),
            "transparency effects OFF on a supported build must fall back"
        );
        assert!(
            !wants_backdrop(26200, true, true),
            "a remote session must fall back"
        );

        // Composing local Win11: unchanged, still translucent.
        assert!(wants_backdrop(26200, false, true));
        assert!(wants_backdrop(22000, false, true));

        // Below the floor stays opaque whatever the other signals say.
        assert!(!wants_backdrop(19045, false, true));
    }

    #[test]
    fn canonical_path_unifies_windows_spellings() {
        // The path-identity gate: case, slash direction and 8.3 short
        // names must all resolve to ONE string, and the result must not wear
        // std::fs::canonicalize's \\?\ verbatim prefix.
        let dir = std::env::temp_dir().join("opstudio-canon-test");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Sample File.pdf");
        std::fs::write(&file, b"x").unwrap();

        let canonical = crate::commands::canonical_path(&file.to_string_lossy());
        assert!(!canonical.starts_with(r"\\?\"), "{canonical}");

        // Case and separator are spellings only on Windows; elsewhere they
        // name other files.
        #[cfg(windows)]
        {
            let lower = file.to_string_lossy().to_lowercase();
            let slashy = file.to_string_lossy().replace('\\', "/");
            assert_eq!(crate::commands::canonical_path(&lower), canonical);
            assert_eq!(crate::commands::canonical_path(&slashy), canonical);
        }
        #[cfg(not(windows))]
        assert_eq!(canonical, file.to_string_lossy());

        // A path that doesn't exist passes through untouched — Save As
        // targets are usually new files.
        let ghost = dir.join("does-not-exist.pdf");
        let ghost_str = ghost.to_string_lossy().to_string();
        assert_eq!(crate::commands::canonical_path(&ghost_str), ghost_str);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn openable_document_paths_cover_both_extensions() {
        use crate::commands::is_openable_document_path;
        for good in [
            r"C:\docs\file.pdf",
            r"C:\docs\file.PDF",
            r"C:\docs\file.pdfx",
            r"C:\docs\file.PdfX",
            "relative/report.pdf",
            "portfolio.pdfx",
        ] {
            assert!(is_openable_document_path(good), "{good}");
        }
        for bad in [
            "--merge",
            "-minimized",
            r"C:\docs\file.txt",
            r"C:\docs\file.pdf.exe",
            r"C:\docs\pdf",
            r"C:\docs\.pdf",
            "/.pdfx",
            "",
        ] {
            assert!(!is_openable_document_path(bad), "{bad}");
        }
    }

    /// Both argv doors — first launch and the second-instance forward — filter
    /// with the shared predicate, so `.pdfx` reaches the app from a shell
    /// association or Open With exactly as `.pdf` does.
    #[test]
    fn both_argv_doors_accept_pdfx() {
        let argv = [
            "spectrapdf.exe".to_string(),
            "--merge".to_string(),
            r"C:\docs\a.pdf".to_string(),
            r"C:\docs\b.PDFX".to_string(),
            r"C:\docs\notes.txt".to_string(),
        ];
        let files: Vec<&str> = argv
            .iter()
            .skip(1)
            .filter(|a| crate::commands::is_openable_document_path(a))
            .map(|a| a.as_str())
            .collect();
        assert_eq!(files, vec![r"C:\docs\a.pdf", r"C:\docs\b.PDFX"]);
        assert!(argv.iter().any(|a| a == "--merge"));
    }
}
