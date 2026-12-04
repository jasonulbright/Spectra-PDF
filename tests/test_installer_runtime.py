"""An upgrade replaces the embedded runtime; it never copies over the old one."""
from __future__ import annotations

import pathlib
import re
import os
import shutil
import subprocess
import sys

import pytest

HOOKS = (pathlib.Path(__file__).resolve().parent.parent / "src-tauri" / "nsis-hooks.nsh").read_text(encoding="utf-8")


def _macro(name: str) -> str:
    found = re.search(rf"^!macro {name}\b.*?^!macroend", HOOKS, re.M | re.S)
    assert found, name
    return found[0]


def test_the_old_runtime_goes_after_the_app_is_closed_and_before_the_copy():
    body = _macro("NSIS_HOOK_PREINSTALL")
    closed = body.index("SPECTRA_REQUIRE_APP_CLOSED")
    assert body.index("StrCpy $SpectraPreparingInstall 1") > closed
    assert "!insertmacro SPECTRA_REMOVE_OLD_RUNTIME" in _macro("SPECTRA_PREPARE_INSTALL_PAYLOAD")


def test_automatic_update_checks_the_target_and_policy_before_payload_cleanup():
    preinstall = _macro("NSIS_HOOK_PREINSTALL")
    select = preinstall.split('${If} $UpdateMode = 1', 1)[1]
    automatic, manual = select.split("${Else}", 1)
    assert "StrCpy $SpectraAutomaticInstall 1" in automatic
    assert "SPECTRA_PREPARE_INSTALL_PAYLOAD" not in automatic
    assert "SPECTRA_REQUIRE_APP_CLOSED" not in automatic
    assert "SPECTRA_REQUIRE_APP_CLOSED" in manual
    check = _macro("CheckIfAppIsRunning")
    automatic, manual = check.split("nsis_tauri_utils::StrReplace", 1)
    assert check.index('SPECTRA_REQUIRE_AUTOMATIC_INSTALL "${EXE}"') < check.index(
        "!insertmacro SPECTRA_PREPARE_INSTALL_PAYLOAD"
    )
    assert "RmShutdown" not in automatic
    assert "RmShutdown" in manual
    guard = _macro("SPECTRA_REQUIRE_AUTOMATIC_INSTALL")
    assert guard.index('ReadRegDWORD $R1 HKLM "${SPECTRA_POLICY_KEY}" "DisableAutoUpdate"') < guard.index(
        'RestartManager_RegisterFile $R0 "$INSTDIR\\${EXE}"'
    )
    assert "RmGetList" in guard
    assert "RmShutdown" not in guard
    assert "FindProcess" in guard
    assert "KillProcess" not in guard
    assert "SetErrorLevel ${SPECTRA_INSTALL_DEFERRED}" in guard


def test_setup_and_uninstall_hold_the_system_update_maintenance_lease():
    preinstall = _macro("NSIS_HOOK_PREINSTALL")
    postinstall = _macro("NSIS_HOOK_POSTINSTALL")
    preuninstall = _macro("NSIS_HOOK_PREUNINSTALL")
    postuninstall = _macro("NSIS_HOOK_POSTUNINSTALL")
    assert preinstall.index("SPECTRA_ACQUIRE_MAINTENANCE") < preinstall.index("SPECTRA_REQUIRE_APP_CLOSED")
    assert "SPECTRA_RELEASE_MAINTENANCE" in postinstall
    assert 'Delete "$SpectraMaintenancePath\\..\\results\\estimated-size-retry.json"' in postinstall
    assert preuninstall.index("SPECTRA_ACQUIRE_MAINTENANCE") < preuninstall.index("SPECTRA_REQUIRE_APP_CLOSED")
    assert "SPECTRA_RELEASE_MAINTENANCE" in postuninstall
    acquire = _macro("SPECTRA_ACQUIRE_MAINTENANCE")
    assert 'ReadEnvStr $SpectraMaintenancePath "ProgramData"' in acquire
    assert '${If} ${FileExists} "$SpectraMaintenancePath"' in acquire
    assert 'CreateFileW(w "$SpectraMaintenancePath\\maintenance.lock"' in acquire
    assert "$COMMONAPPDATA" not in HOOKS
    assert "i 0, p 0, i 4" in acquire, "setup and uninstall request an exclusive OPEN_ALWAYS handle"


@pytest.mark.skipif(sys.platform != "win32", reason="NSIS lease probe runs on Windows")
@pytest.mark.parametrize("machine_dir", ["Spectra PDF Update", "Spectra PDF Update Trial"])
def test_compiled_maintenance_lease_resolves_programdata_and_blocks_an_active_worker(tmp_path, machine_dir):
    local = pathlib.Path(os.environ.get("LOCALAPPDATA", ""))
    makensis = next(
        (
            path
            for path in (
                local / "tauri" / "NSIS" / "Bin" / "makensis.exe",
                local / "tauri" / "NSIS" / "makensis.exe",
            )
            if path.is_file()
        ),
        None,
    )
    makensis = makensis or shutil.which("makensis")
    if not makensis:
        pytest.skip("makensis is not installed")

    import ctypes

    exe = tmp_path / "maintenance-lease.exe"
    script = tmp_path / "maintenance-lease.nsi"
    script_source = "\n".join(
        [
            "Unicode true",
            "RequestExecutionLevel user",
            "SilentInstall silent",
            f'OutFile "{exe}"',
            "!include LogicLib.nsh",
            "!include FileFunc.nsh",
            f'!define SPECTRA_MACHINE_DIR "{machine_dir}"',
            "Var SpectraMaintenanceHandle",
            "Var SpectraMaintenancePath",
            _macro("SPECTRA_ACQUIRE_MAINTENANCE"),
            _macro("SPECTRA_RELEASE_MAINTENANCE"),
            "Section",
            "  !insertmacro SPECTRA_ACQUIRE_MAINTENANCE",
            "  !insertmacro SPECTRA_RELEASE_MAINTENANCE",
            "SectionEnd",
        ]
    )
    script.write_text(script_source, encoding="utf-8-sig")
    build = subprocess.run([str(makensis), "/V2", str(script)], capture_output=True, text=True, check=False)
    assert build.returncode == 0, build.stdout + build.stderr

    program_data = tmp_path / "ProgramData"
    system_dir = program_data / machine_dir / "system"
    system_dir.mkdir(parents=True)
    lock = system_dir / "maintenance.lock"
    env = os.environ.copy()
    env["ProgramData"] = str(program_data)

    allowed = subprocess.run([str(exe)], env=env, check=False)
    assert allowed.returncode == 0
    assert lock.is_file()
    production_lock = program_data / "Spectra PDF Update" / "system" / "maintenance.lock"
    if machine_dir == "Spectra PDF Update Trial":
        assert not production_lock.exists()

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.CreateFileW.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p,
                                     ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p]
    kernel32.CreateFileW.restype = ctypes.c_void_p
    kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
    kernel32.CloseHandle.restype = ctypes.c_int
    held = kernel32.CreateFileW(str(lock), 0xC0000000, 0, None, 4, 0x00200080, None)
    assert held not in (None, ctypes.c_void_p(-1).value), ctypes.get_last_error()
    try:
        refused = subprocess.run([str(exe)], env=env, check=False)
        assert refused.returncode == 4
    finally:
        assert kernel32.CloseHandle(held)


@pytest.mark.skipif(sys.platform != "win32", reason="NSIS Restart Manager probe runs on Windows")
def test_compiled_restart_manager_session_returns_a_usable_handle(tmp_path):
    local = pathlib.Path(os.environ.get("LOCALAPPDATA", ""))
    makensis = next(
        (
            path
            for path in (
                local / "tauri" / "NSIS" / "Bin" / "makensis.exe",
                local / "tauri" / "NSIS" / "makensis.exe",
            )
            if path.is_file()
        ),
        None,
    )
    makensis = makensis or shutil.which("makensis")
    if not makensis:
        pytest.skip("makensis is not installed")

    exe = tmp_path / "restart-manager-session.exe"
    script = tmp_path / "restart-manager-session.nsi"
    script_source = "\n".join(
        [
            "Unicode true",
            "RequestExecutionLevel user",
            "SilentInstall silent",
            f'OutFile "{exe}"',
            "!include LogicLib.nsh",
            "!include Win\\RestartManager.nsh",
            _macro("SPECTRA_START_RESTART_MANAGER_SESSION"),
            "Section",
            '  StrCpy $R1 ""',
            "  !insertmacro SPECTRA_START_RESTART_MANAGER_SESSION",
            "  StrCpy $R1 $R0",
            "  !insertmacro SPECTRA_START_RESTART_MANAGER_SESSION",
            '  ${If} $R0 == ""',
            "    SetErrorLevel 4",
            "  ${Else}",
            '    StrCpy $0 "unknown"',
            '    !insertmacro RestartManager_RegisterFile $R0 "$SYSDIR\\notepad.exe"',
            '    ${If} $0 != "0"',
            "      SetErrorLevel 5",
            "    ${Else}",
            '      StrCpy $1 "unknown"',
            '      StrCpy $2 "0"',
            '      StrCpy $3 "unknown"',
            "      System::Call 'RSTRTMGR::RmGetList(i$R0, *i .r1, *i .r2, p 0, *i .r3) i .r0'",
            '      ${If} $0 != "0"',
            "        SetErrorLevel 6",
            "      ${EndIf}",
            '      !insertmacro RestartManager_EndSession $R0',
            '      !insertmacro RestartManager_EndSession $R1',
            "    ${EndIf}",
            "  ${EndIf}",
            "SectionEnd",
        ]
    )
    script.write_text(script_source, encoding="utf-8-sig")
    build = subprocess.run([str(makensis), "/V2", str(script)], capture_output=True, text=True, check=False)
    assert build.returncode == 0, build.stdout + build.stderr

    result = subprocess.run([str(exe)], check=False)
    assert result.returncode == 0


def test_automatic_restart_manager_uses_process_fallback_on_api_error():
    session = _macro("SPECTRA_START_RESTART_MANAGER_SESSION")
    assert "!insertmacro RestartManager_StartSession $R0" in session
    assert "RmStartSession" not in session
    automatic = _macro("SPECTRA_REQUIRE_AUTOMATIC_INSTALL")
    assert '${If} $0 == "0"' in automatic
    assert "RmGetList(i$R0," in automatic
    assert '${AndIf} $1 == "0"' in automatic
    assert '${AndIf} $2 == "0"' in automatic
    assert '${AndIf} $3 == "0"' in automatic
    assert 'StrCpy $2 "0"' in automatic
    assert "*i .r2" in automatic
    assert '${If} $0 == "234"' in automatic
    assert 'nsis_tauri_utils::FindProcess "${EXE}"' in automatic
    assert automatic.index("RmGetList") < automatic.index("nsis_tauri_utils::FindProcess")
    assert '${If} $R1 != "0"' in automatic
    manual = _macro("CheckIfAppIsRunning")
    assert 'RestartManager_RegisterFile $R0 "$INSTDIR\\${EXE}"' in manual
    assert 'StrCpy $2 "0"' in manual
    assert "*i .r2" in manual
    assert "RmGetList(i$R0," in manual
    assert "RmShutdown(i$R0," in manual
    assert '${If} $0 == "234"' in manual
    assert '${ElseIf} $0 != "0"' in manual


def test_template_admission_override_and_invocation_are_mandatory():
    assert "!ifmacrondef CheckIfAppIsRunning\n  !error" in HOOKS
    assert "!define SpectraInstallAdmissionPending" in _macro("NSIS_HOOK_PREINSTALL")
    assert "!define SpectraInstallAdmissionWired" in _macro("CheckIfAppIsRunning")
    assert "!ifndef SpectraInstallAdmissionWired\n    !error" in _macro("NSIS_HOOK_POSTINSTALL")


def test_manual_target_query_failure_exits_before_payload_cleanup():
    check = _macro("CheckIfAppIsRunning")
    assert check.count("Goto spectra_manual_query_failed_") == 3
    failure = check.split("spectra_manual_query_failed_${SpectraImageCheck}:", 1)[1]
    failure, admitted = failure.split("spectra_image_check_done_${SpectraImageCheck}:", 1)
    assert failure.index("${IfNot} ${Silent}") < failure.index("${AndIf} $PassiveMode != 1") < failure.index("MessageBox")
    assert "SetErrorLevel 4\n  Quit" in failure
    assert "!insertmacro SPECTRA_PREPARE_INSTALL_PAYLOAD" in admitted


def test_only_this_applications_embeddable_runtime_is_removed():
    body = _macro("SPECTRA_REMOVE_OLD_RUNTIME")
    guard, removal = body.split("RMDir", 1)
    for proof in (r"$INSTDIR\spectrapdf.exe", r"$INSTDIR\engine\__startup__.py", r"$INSTDIR\python\python*._pth"):
        assert f'${{FileExists}} "{proof}"' in guard, proof
    assert removal.split("\n")[0].strip() == r'/r "$INSTDIR\python"'
    assert HOOKS.count(r'RMDir /r "$INSTDIR\python"') == 1
