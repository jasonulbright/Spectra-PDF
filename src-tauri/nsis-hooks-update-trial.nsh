; This wrapper is selected only by a local update-test-source Tauri config.
; It isolates machine paths and skips production shell, printer, and file-menu
; integration while exercising the installed updater lifecycle.
!define SPECTRA_UPDATE_TRIAL
!include "${__FILEDIR__}\nsis-hooks.nsh"
