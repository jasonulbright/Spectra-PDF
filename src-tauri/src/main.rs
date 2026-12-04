// Prevents additional console window on Windows in release (GUI mode).
// CLI mode reattaches to the parent console for stdout/stderr.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use clap::Parser;
use spectrapdf_lib::cli::{classify_launch, Cli, CliCommand, LaunchMode};

fn main() {
    // Before any thread exists: every later temp path, the webview's file
    // scope and every child process resolve against TMPDIR.
    #[cfg(target_os = "linux")]
    spectrapdf_lib::private_temp_linux::adopt();

    // The bundling hook uses this exit code to refuse an installer config
    // paired with an executable built for the other updater identity.
    let argv: Vec<String> = std::env::args().collect();
    if argv.len() == 2 && argv[1] == "--spectrapdf-build-mode" {
        #[cfg(feature = "update-test-source")]
        std::process::exit(73);
        #[cfg(not(feature = "update-test-source"))]
        std::process::exit(74);
    }

    // The scanner host is dispatched before anything else: it must not attach
    // a console, raise a dialog, or reach the parser, and its stdio carries a
    // protocol that any other output would corrupt.
    #[cfg(any(windows, target_os = "linux"))]
    if spectrapdf_lib::scan_host::host_arg_present(&argv) {
        std::process::exit(spectrapdf_lib::scan_host::serve());
    }

    // The update modes run headless with no console, before the parser and
    // before anything that would create a window.
    if let Some(code) = spectrapdf_lib::updates::cli::dispatch(&argv) {
        std::process::exit(code);
    }

    // A portable update cut off mid-swap is settled before any part of the
    // payload is loaded.
    {
        use spectrapdf_lib::updates::cli::StartDecision;
        let command_line = spectrapdf_lib::cli::is_command_line_run(&argv);
        match spectrapdf_lib::updates::cli::recover_portable_swap_at_start(&argv, command_line, attach_parent_console) {
            StartDecision::Start => {}
            StartDecision::HandOver => std::process::exit(0),
            StartDecision::Exit(code) => std::process::exit(code),
            StartDecision::Refuse(why) => {
                report_refused_start(&argv, &why);
                std::process::exit(1);
            }
        }
    }

    // Handle /? before anything else — show a GUI help dialog.
    // Clap doesn't recognize / switches, so we intercept early.
    if std::env::args().any(|a| a == "/?" || a == "-?") {
        show_help_dialog();
        std::process::exit(0);
    }

    // PowerShell can give a GUI-subsystem native command pipe handles even
    // while the user is at an interactive prompt. `scan-test` is a hardware
    // checklist, so attach to the caller's console and prefer CONIN$ for its
    // answers. Other CLI commands preserve redirected stdio as before.
    let scan_test_interactive = classify_launch(&argv) == LaunchMode::Parse
        && matches!(
            Cli::try_parse_from(&argv),
            Ok(cli)
                if matches!(
                    cli.command,
                    Some(CliCommand::ScanTest(ref args)) if !args.list
                )
        );
    // A keyboard-driven scan-test runs in a console window of its own: the
    // exe is GUI-subsystem, so the shell does not wait for it and would
    // redraw its prompt over the run. Redirected runs keep the parent console.
    let own_window = scan_test_interactive && open_scan_test_window(&argv);
    if !own_window {
        attach_parent_console_with_keyboard_input(scan_test_interactive);
    }

    if let Some(refusal) = spectrapdf_lib::cli::launch_refusal(&argv) {
        eprintln!("error: {refusal}");
        if own_window {
            hold_scan_test_window();
        }
        std::process::exit(2);
    }

    // Document arguments reach the GUI without passing through the parser,
    // which has no positional to hold them and would exit 2 with no console to
    // print to. `spectrapdf_lib::run` reads argv itself for paths, `--merge`
    // and `--minimized`.
    let args: Vec<String> = std::env::args().collect();
    if classify_launch(&args) == LaunchMode::Gui {
        spectrapdf_lib::run();
        return;
    }

    let cli = Cli::parse();

    match cli.command {
        Some(command) => {
            let code = spectrapdf_lib::cli::run(command, cli.gs_path);
            if own_window {
                hold_scan_test_window();
            }
            std::process::exit(code);
        }
        None if cli.minimized => {
            // --minimized flag without a subcommand — launch GUI minimized
            spectrapdf_lib::run();
        }
        None => {
            // No subcommand — launch the GUI as normal
            spectrapdf_lib::run();
        }
    }
}

/// Attach to the parent process's console and redirect std handles
/// so that Rust's println!/eprintln! output is visible when invoked
/// from cmd or PowerShell. Required because the exe uses
/// `windows_subsystem = "windows"` which starts with no console.
#[cfg(windows)]
fn attach_parent_console() {
    attach_parent_console_with_keyboard_input(false);
}

#[cfg(windows)]
fn attach_parent_console_with_keyboard_input(force_console_stdin: bool) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const u8,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *const u8,
        ) -> isize;
        fn SetStdHandle(n_std_handle: u32, h_handle: isize) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> isize;
        fn GetFileType(h_file: isize) -> u32;
        fn GetConsoleMode(h_console_handle: isize, lp_mode: *mut u32) -> i32;
    }

    const ATTACH_PARENT_PROCESS: u32 = 0xFFFFFFFF;
    const GENERIC_WRITE: u32 = 0x40000000;
    const GENERIC_READ: u32 = 0x80000000;
    const FILE_SHARE_READ: u32 = 0x00000001;
    const FILE_SHARE_WRITE: u32 = 0x00000002;
    const OPEN_EXISTING: u32 = 3;
    const STD_INPUT_HANDLE: u32 = 0xFFFFFFF6u32; // -10 as u32
    const STD_OUTPUT_HANDLE: u32 = 0xFFFFFFF5u32; // -11 as u32
    const STD_ERROR_HANDLE: u32 = 0xFFFFFFF4u32; // -12 as u32
    const INVALID_HANDLE_VALUE: isize = -1;
    const FILE_TYPE_DISK: u32 = 1;
    const FILE_TYPE_CHAR: u32 = 2;
    const FILE_TYPE_PIPE: u32 = 3;

    // SAFETY: Pointers passed to Win32 calls below refer to live local values
    // or NUL-terminated buffers, with null used only for optional parameters.
    // Handles passed to GetFileType are checked first, and handles installed
    // by SetStdHandle are validated inherited handles or just opened devices.
    unsafe {
        // A release GUI-subsystem executable can still inherit redirected
        // standard handles from a CLI caller. Keep them: replacing redirected
        // output or input with a console handle would break pipelines.
        let stdin = GetStdHandle(STD_INPUT_HANDLE);
        let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
        let stderr = GetStdHandle(STD_ERROR_HANDLE);
        let is_redirected = |handle| {
            if handle == 0 || handle == INVALID_HANDLE_VALUE {
                return false;
            }
            match GetFileType(handle) {
                FILE_TYPE_DISK | FILE_TYPE_PIPE => true,
                FILE_TYPE_CHAR => {
                    // NUL is a character device too. Only an actual console
                    // should be replaced by CONOUT$ after attaching.
                    let mut mode = 0;
                    GetConsoleMode(handle, &mut mode) == 0
                }
                _ => false,
            }
        };
        let stdin_redirected = is_redirected(stdin);
        let stdout_redirected = is_redirected(stdout);
        let stderr_redirected = is_redirected(stderr);
        if !force_console_stdin && stdin_redirected && stdout_redirected && stderr_redirected {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return; // No parent console (e.g., double-clicked)
        }

        // Open the console output device
        let conout: Vec<u16> = OsStr::new("CONOUT$")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let handle = CreateFileW(
            conout.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null(),
        );

        // GUI-subsystem processes do not get a usable console input handle
        // just by calling AttachConsole. Open CONIN$ explicitly so interactive
        // commands such as `scan-test` can read keyboard input in PowerShell.
        let conin: Vec<u16> = OsStr::new("CONIN$")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let input = CreateFileW(
            conin.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null(),
        );

        // AttachConsole may replace standard handles. Restore each caller's
        // redirect independently even if opening the console device fails.
        if force_console_stdin && input != INVALID_HANDLE_VALUE {
            SetStdHandle(STD_INPUT_HANDLE, input);
        } else if stdin_redirected {
            SetStdHandle(STD_INPUT_HANDLE, stdin);
        } else if input != INVALID_HANDLE_VALUE {
            SetStdHandle(STD_INPUT_HANDLE, input);
        }
        if stdout_redirected {
            SetStdHandle(STD_OUTPUT_HANDLE, stdout);
        } else if handle != INVALID_HANDLE_VALUE {
            SetStdHandle(STD_OUTPUT_HANDLE, handle);
        }
        if stderr_redirected {
            SetStdHandle(STD_ERROR_HANDLE, stderr);
        } else if handle != INVALID_HANDLE_VALUE {
            SetStdHandle(STD_ERROR_HANDLE, handle);
        }
    }
}

/// Moves an interactive `scan-test` into its own console window.
///
/// Returns true when the process now owns a fresh console with CONIN$ and
/// CONOUT$ installed as the standard handles. Returns false when the run is
/// redirected, has no parent console, or a window cannot be created. The
/// caller then attaches to the parent console as before: after a failed
/// window this function has already released its own console and does not
/// re-attach.
#[cfg(windows)]
fn open_scan_test_window(argv: &[String]) -> bool {
    use spectrapdf_lib::scantest::{
        scan_test_window, ScanTestWindow, StdHandleKind, SCAN_TEST_NEW_WINDOW_NOTICE,
    };
    use std::ffi::OsStr;
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn AllocConsole() -> i32;
        fn FreeConsole() -> i32;
        fn SetConsoleTitleW(title: *const u16) -> i32;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const u8,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *const u8,
        ) -> isize;
        fn SetStdHandle(n_std_handle: u32, h_handle: isize) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> isize;
        fn GetFileType(h_file: isize) -> u32;
        fn GetConsoleMode(h_console_handle: isize, lp_mode: *mut u32) -> i32;
    }

    const ATTACH_PARENT_PROCESS: u32 = 0xFFFFFFFF;
    const GENERIC_WRITE: u32 = 0x40000000;
    const GENERIC_READ: u32 = 0x80000000;
    const FILE_SHARE_READ: u32 = 0x00000001;
    const FILE_SHARE_WRITE: u32 = 0x00000002;
    const OPEN_EXISTING: u32 = 3;
    const STD_INPUT_HANDLE: u32 = 0xFFFFFFF6u32;
    const STD_OUTPUT_HANDLE: u32 = 0xFFFFFFF5u32;
    const STD_ERROR_HANDLE: u32 = 0xFFFFFFF4u32;
    const INVALID_HANDLE_VALUE: isize = -1;

    let wide = |text: &str| -> Vec<u16> { OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect() };
    let list = matches!(
        Cli::try_parse_from(argv),
        Ok(cli) if matches!(cli.command, Some(CliCommand::ScanTest(ref args)) if args.list)
    );

    // SAFETY: Win32 calls below take live local buffers or NUL-terminated
    // wide strings; handles are checked against INVALID_HANDLE_VALUE before
    // they are installed. `File::from_raw_handle` takes `parent_out`, which
    // `CreateFileW` just returned: it is open, nothing else stores or closes
    // it, and the `File` closes it on drop.
    unsafe {
        let kind = |which: u32| {
            let handle = GetStdHandle(which);
            let present = handle != 0 && handle != INVALID_HANDLE_VALUE;
            let mut mode = 0;
            let file_type = if present { GetFileType(handle) } else { 0 };
            let console_ok = present && GetConsoleMode(handle, &mut mode) != 0;
            StdHandleKind::from_file_type(present, file_type, console_ok)
        };
        let window = scan_test_window(
            list,
            kind(STD_INPUT_HANDLE),
            kind(STD_OUTPUT_HANDLE),
            kind(STD_ERROR_HANDLE),
        );
        if window != ScanTestWindow::OwnWindow {
            return false;
        }

        // Tell the caller where the run went, while still attached to it.
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return false; // No parent console: nothing to leave, keep today's path.
        }
        let conout = wide("CONOUT$");
        let parent_out = CreateFileW(
            conout.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null(),
        );
        if parent_out != INVALID_HANDLE_VALUE {
            use std::os::windows::io::{FromRawHandle, RawHandle};
            let mut out = std::fs::File::from_raw_handle(parent_out as RawHandle);
            let _ = writeln!(out, "{SCAN_TEST_NEW_WINDOW_NOTICE}");
            let _ = out.flush();
        }

        FreeConsole();
        if AllocConsole() == 0 {
            // No console is attached now. The caller re-attaches to the
            // parent and installs the handles, as it always did.
            return false;
        }
        let title = wide("Spectra PDF scan-test");
        SetConsoleTitleW(title.as_ptr());

        let input = CreateFileW(
            wide("CONIN$").as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null(),
        );
        let output = CreateFileW(
            conout.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null(),
        );
        if input == INVALID_HANDLE_VALUE || output == INVALID_HANDLE_VALUE {
            // The new window is unusable. Leave it; the caller re-attaches.
            FreeConsole();
            return false;
        }
        SetStdHandle(STD_INPUT_HANDLE, input);
        SetStdHandle(STD_OUTPUT_HANDLE, output);
        SetStdHandle(STD_ERROR_HANDLE, output);
    }
    true
}

/// Keeps the scan-test window open until the tester has read the report path.
#[cfg(windows)]
fn hold_scan_test_window() {
    use spectrapdf_lib::scantest::{Console, StdioConsole, SCAN_TEST_CLOSE_PROMPT};
    let console = StdioConsole::new();
    console.say("");
    let _ = console.ask(SCAN_TEST_CLOSE_PROMPT);
}

#[cfg(not(windows))]
fn open_scan_test_window(_argv: &[String]) -> bool {
    false
}

#[cfg(not(windows))]
fn hold_scan_test_window() {}

#[cfg(not(windows))]
fn attach_parent_console() {
    // No-op on non-Windows platforms
}

#[cfg(not(windows))]
fn attach_parent_console_with_keyboard_input(_force_console_stdin: bool) {
}

/// Names why the app did not start: on stderr for every run, and in a message
/// box for a window launch, which has no console to read.
fn report_refused_start(argv: &[String], why: &str) {
    attach_parent_console();
    eprintln!("error: {why}");
    if classify_launch(argv) == LaunchMode::Gui {
        refused_start_box(why);
    }
}

#[cfg(windows)]
fn refused_start_box(why: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    extern "system" {
        fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, utype: u32) -> i32;
    }

    const MB_OK: u32 = 0x00000000;
    const MB_ICONWARNING: u32 = 0x00000030;

    let wide = |text: &str| -> Vec<u16> { OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect() };
    let text = wide(why);
    let caption = wide("Spectra PDF did not start");
    unsafe {
        MessageBoxW(0, text.as_ptr(), caption.as_ptr(), MB_OK | MB_ICONWARNING);
    }
}

#[cfg(not(windows))]
fn refused_start_box(_why: &str) {}

/// Show a Win32 MessageBox with CLI usage examples.
/// MessageBox natively supports Ctrl+C to copy full contents
/// but does not allow text selection or highlighting.
#[cfg(windows)]
fn show_help_dialog() {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    extern "system" {
        fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, utype: u32) -> i32;
    }

    const MB_OK: u32 = 0x00000000;
    const MB_ICONINFORMATION: u32 = 0x00000040;

    let version = env!("CARGO_PKG_VERSION");

    let text = format!(
        "Spectra PDF v{version} - Command Line Usage\r\n\
         \r\n\
         When invoked without a subcommand, the GUI launches.\r\n\
         Use a subcommand to run headless from the command line.\r\n\
         \r\n\
         SUBCOMMANDS:\r\n\
         \r\n\
         spectrapdf compress input.pdf -o out.pdf --quality ebook\r\n\
         spectrapdf merge a.pdf b.pdf -o merged.pdf\r\n\
         spectrapdf rotate input.pdf -o out.pdf --angle 90 --pages 1,3,5\r\n\
         spectrapdf split input.pdf -o out_dir/ --ranges \"1-3,5-7\"\r\n\
         spectrapdf encrypt input.pdf -o out.pdf --password secret\r\n\
         spectrapdf decrypt input.pdf -o out.pdf --password secret\r\n\
         spectrapdf pdfa input.pdf -o out.pdf --level 2b\r\n\
         spectrapdf extract-text input.pdf --pages 1,2,3\r\n\
         spectrapdf delete input.pdf -o out.pdf --pages 3,7\r\n\
         spectrapdf metadata input.pdf --title \"Title\" -o out.pdf\r\n\
         spectrapdf print input.pdf --printer \"Printer Name\" --pages 1-3\r\n\
         spectrapdf printers\r\n\
         spectrapdf scanners\r\n\
         spectrapdf scan --device \"Device Id\" --dpi 300 -o scan.pdf\r\n\
         spectrapdf scan-test --list\r\n\
         spectrapdf batch input_dir/ -o out_dir/ compress --quality ebook\r\n\
         \r\n\
         FLAGS:\r\n\
         \r\n\
         --help          Show detailed help (requires terminal)\r\n\
         --version       Show version\r\n\
         --minimized     Start GUI minimized to system tray\r\n\
         /?              Show this dialog\r\n\
         \r\n\
         EXIT CODES:\r\n\
         \r\n\
         0  Success\r\n\
         1  Operation error\r\n\
         2  Invalid arguments\r\n\
         \r\n\
         Press Ctrl+C to copy this text."
    );

    let caption = format!("Spectra PDF v{version}");

    let text_wide: Vec<u16> = OsStr::new(&text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let caption_wide: Vec<u16> = OsStr::new(&caption)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        MessageBoxW(
            0,
            text_wide.as_ptr(),
            caption_wide.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

#[cfg(not(windows))]
fn show_help_dialog() {
    // Fallback: print to stdout
    println!("Use --help for usage information.");
}
