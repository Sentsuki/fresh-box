; Custom NSIS hooks for fresh-box — see tauri.conf.json's
; `bundle.windows.nsis.installerHooks`.
;
; Registers/unregisters the sing-box-daemon Windows service as part of the
; app's own install/uninstall, instead of leaving it to a separate step in
; Settings. The installer already runs elevated (installMode = perMachine,
; required for `$INSTDIR` to satisfy boxdd's install-directory ACL check —
; see `daemon::install` on the Rust side), so no extra UAC prompt is
; needed here; `nsExec::ExecToLog` also surfaces boxdd's own output in the
; installer's details view if something goes wrong.
;
; This isn't the only way in: Settings still exposes its own Install/
; Uninstall button (`daemon::install::install_service`/`uninstall_service`)
; as a manual fallback/repair path for anyone who skips this, upgrades the
; daemon binary in place, or hits an installer that predates this hook.

; Refuses to install anywhere outside Program Files.
;
; boxdd's `service install` (`secureWindowsInstallation` in
; security_windows.go upstream) only accepts an install directory on a
; fixed NTFS drive whose every ancestor is owned by SYSTEM/Administrators/
; TrustedInstaller and isn't writable by anyone else. Program Files meets
; that out of the box; a typical custom pick like `D:\Apps\fresh-box`
; doesn't (`D:\Apps` is usually owned by the user and inherits
; Authenticated Users: Modify), and neither does a removable or exFAT
; drive. Without this check such an install copies every file and only
; fails at the very end when registering the service — and every later
; retry (DaemonGate, Settings) fails the same way, since the location
; itself is the problem. Checking the location up front, before anything
; is stopped or copied, turns that into a clear message instead.
;
; Deliberately stricter than boxdd's real check: a hand-secured directory
; elsewhere would pass boxdd but is rejected here. Re-implementing the
; full ACL walk in the installer (as sing-box-for-desktop's
; installer-preflight.ps1 does) isn't worth it for that edge case.
;
; Kept as its own macro (not inlined into NSIS_HOOK_PREINSTALL) so it can
; be exercised on its own without also running that hook's
; `taskkill sing-box-daemon.exe`.
!macro FRESHBOX_REQUIRE_PROGRAM_FILES
  ; Normalize first so `C:\Program Files\..\Apps` can't sneak past the
  ; prefix check. Win32 GetFullPathNameW doesn't require the path to exist;
  ; on failure fall back to the raw `$INSTDIR`, which only makes the check
  ; stricter, never looser.
  System::Call 'kernel32::GetFullPathNameW(w "$INSTDIR", i ${NSIS_MAX_STRLEN}, w .r0, p 0) i .r1'
  ${If} $1 == 0
  ${OrIf} $1 >= ${NSIS_MAX_STRLEN}
    StrCpy $0 "$INSTDIR"
  ${EndIf}

  ; Prefixes include the trailing backslash, so `C:\Program Files Evil\...`
  ; doesn't match. `==` in LogicLib is StrCmp, i.e. case-insensitive.
  StrCpy $1 0
  StrLen $2 "$PROGRAMFILES64\"
  StrCpy $3 $0 $2
  ${If} $3 == "$PROGRAMFILES64\"
    StrCpy $1 1
  ${EndIf}
  StrLen $2 "$PROGRAMFILES32\"
  StrCpy $3 $0 $2
  ${If} $3 == "$PROGRAMFILES32\"
    StrCpy $1 1
  ${EndIf}

  ${If} $1 == 0
    ; Tauri's Install section runs `SetOutPath $INSTDIR` right before this
    ; hook, so the target directory may have just been created. Remove it
    ; if (and only if) it's still empty — plain RMDir never deletes
    ; contents, so an existing install at that path is left untouched.
    ; Step out of it first: a process can't remove its own current
    ; directory.
    SetOutPath "$TEMP"
    RMDir "$INSTDIR"
    MessageBox MB_OK|MB_ICONSTOP "fresh-box must be installed inside Program Files:$\r$\n$PROGRAMFILES64$\r$\n$\r$\nIts background service (sing-box-daemon) only runs from a folder that standard users can't modify, and the selected folder doesn't qualify:$\r$\n$INSTDIR$\r$\n$\r$\nNo files were installed. Please run the installer again and keep the default location." /SD IDOK
    Abort "fresh-box must be installed inside Program Files."
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; Before touching anything (stopping the daemon, copying files), make
  ; sure the location can actually host the service at all.
  !insertmacro FRESHBOX_REQUIRE_PROGRAM_FILES

  ; Runs before any files are copied. On an in-place upgrade, `$INSTDIR`
  ; already points at the *previous* install, and its sing-box-daemon
  ; Windows service (plus any per-session worker relay processes fresh-box
  ; itself spawned — see `daemon::worker` on the Rust side) may still be
  ; running, with `resources\daemon\*.dll` (libcronet.dll, wintun.dll, ...)
  ; mapped into those processes. Windows refuses to overwrite a DLL that's
  ; currently loaded by a running process, which is exactly the "Access is
  ; denied" error users hit partway through an overwrite install. Stop
  ; everything holding those files open first so the copy can succeed;
  ; NSIS_HOOK_POSTINSTALL below reinstalls/restarts the service against the
  ; freshly-copied exe.
  IfFileExists "$INSTDIR\resources\daemon\sing-box-daemon.exe" 0 skip_daemon_stop
    DetailPrint "Stopping sing-box-daemon service..."
    nsExec::ExecToLog '"$INSTDIR\resources\daemon\sing-box-daemon.exe" service stop'
    Pop $0
    DetailPrint "sing-box-daemon service stop exit code: $0"
  skip_daemon_stop:

  ; `service stop` only stops the service's own process (`service run`).
  ; Worker relay processes are separate children of the *app*, not the
  ; service, and won't go down with it — make sure nothing left from
  ; resources\daemon is still holding files open before the copy phase
  ; starts. Best-effort: ignore the exit code (nothing to kill is fine).
  nsExec::ExecToLog 'taskkill /F /IM sing-box-daemon.exe /T'
  Pop $0
!macroend

; Turns "launch at startup" on at the end of every install, whatever it was
; set to before.
;
; Autostart lives only in the HKCU Run key (see `commands::app` on the Rust
; side), and Tauri's uninstaller deletes that value. The installer's
; "Uninstall before installing" option runs that uninstaller, so what looks
; like an upgrade used to switch autostart off silently. Having it on by
; default was chosen over remembering the old state: simpler, at the cost
; of re-enabling it for someone who had turned it off.
;
; Not in /UPDATE mode: in-app updates never go through the uninstaller, so
; the setting survives and is left as the user has it.
;
; Writes what `tauri-plugin-autostart` writes, so the switch in Settings
; sees and controls the same entry; `--autostart` must match
; `AUTOSTART_ARG` in src/lib.rs. Task Manager's own disabled flag
; (StartupApproved\Run) is left alone, so an entry turned off there stays off.
!macro FRESHBOX_ENABLE_AUTOSTART
  ${If} $UpdateMode <> 1
    DetailPrint "Enabling launch at startup..."
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}" '"$INSTDIR\${MAINBINARYNAME}.exe" --autostart'
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Before the service registration, which can abort the install.
  !insertmacro FRESHBOX_ENABLE_AUTOSTART

  ; `service install` both creates a fresh service and updates an existing
  ; one in place (new exe path/args, then stop + start) — see
  ; `serviceInstall` in cmd_service_windows.go upstream — so this is the
  ; right call for first installs and upgrades alike.
  DetailPrint "Installing sing-box-daemon service..."
  nsExec::ExecToLog '"$INSTDIR\resources\daemon\sing-box-daemon.exe" service install --working-directory "C:\ProgramData\sing-box-daemon"'
  Pop $0
  DetailPrint "sing-box-daemon service install exit code: $0"

  ; Non-zero exit code (or "error" if nsExec couldn't launch the exe at
  ; all) means the service isn't registered/running, and the app can't
  ; connect without it. Don't let the installer report success in that
  ; case. This runs at the very end of the Install section, so the app's
  ; files and its Add/Remove Programs entry are already in place: we fail
  ; the install *without* rolling those back — on an upgrade the previous
  ; version's files are already overwritten, so rolling back would leave
  ; the user with nothing, while keeping them leaves the app's own repair
  ; paths working: the DaemonGate prompt shown on launch
  ; (src/components/global/DaemonGate.tsx) and the Install/Restart Service
  ; buttons in Settings (see the header comment). Aborting also skips
  ; `.onInstSuccess` (no auto-relaunch after an updater run) and keeps the
  ; passive-mode window open, so the failure is actually visible.
  ${If} $0 != 0
    MessageBox MB_OK|MB_ICONSTOP "fresh-box was installed, but the sing-box-daemon service could not be registered or started (exit code: $0).$\r$\n$\r$\nSee 'Show details' in the installer for the daemon's output. When you open fresh-box it will offer to install or start the service (also available under Settings), or you can run this installer again." /SD IDOK
    Abort "sing-box-daemon service installation failed (exit code: $0)."
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; Runs before files are deleted, so the daemon exe is still there to run.
  DetailPrint "Uninstalling sing-box-daemon service..."
  nsExec::ExecToLog '"$INSTDIR\resources\daemon\sing-box-daemon.exe" service uninstall'
  Pop $0
  DetailPrint "sing-box-daemon service uninstall exit code: $0"

  ; `service uninstall` only deregisters the service — it doesn't remove
  ; its own working directory (see `serviceUninstall` in
  ; cmd_service_windows.go upstream). That directory is NOT just
  ; daemon-internal bookkeeping: sing-box itself runs inside the per-user
  ; subdirectory `users\<sha256(SID)>\` (`userWorkingDirectory` in
  ; boxdd's snapshot.go), so it holds the profile's `cache.db` — the
  ; nodes picked in each selector group (`StoreSelected`), plus the clash
  ; mode, downloaded rule-sets and FakeIP state.
  ;
  ; So only wipe it when the user explicitly asked for that, via the
  ; "Delete the application data" checkbox Tauri's template adds to the
  ; uninstall confirm page (`$DeleteAppDataCheckboxState`, set in
  ; `un.ConfirmLeave`; it stays empty — i.e. keep — for passive/silent
  ; uninstalls, which skip that page). This matters most for the
  ; installer's "Uninstall before installing" upgrade path: it runs this
  ; uninstaller first, and deleting here used to lose every node
  ; selection on what the user thought was just an upgrade. Never wipe in
  ; /UPDATE mode either, matching the template's own app-data cleanup
  ; condition right after this hook.
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    DetailPrint "Deleting sing-box-daemon data (C:\ProgramData\sing-box-daemon)..."
    RMDir /r "C:\ProgramData\sing-box-daemon"
  ${EndIf}

  ; Output of the last elevated service command, written at runtime (see
  ; `config::get_elevated_log_dir` on the Rust side), so the template's
  ; file list doesn't know about it and `$INSTDIR` would be left behind.
  ; Only administrators can write here, so a recursive delete is safe.
  RMDir /r "$INSTDIR\elevated"

  ; %LOCALAPPDATA%\fresh-box (subscriptions/settings) is handled in
  ; NSIS_HOOK_POSTUNINSTALL below, not here: this hook runs *before* the
  ; template's CheckIfAppIsRunning, so the app may still be open and
  ; holding fresh-box.db.
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Deletes fresh-box's own per-user data — %LOCALAPPDATA%\fresh-box,
  ; i.e. subscriptions/profiles, fresh-box.db (settings, selected
  ; profile), logs; see `config::paths::get_app_data_root` on the Rust
  ; side — under the same opt-in as the daemon data above: the "Delete
  ; the application data" checkbox, never in /UPDATE mode. Without this
  ; that checkbox only removed Tauri's %LOCALAPPDATA%\com.freshbox.client
  ; (just the WebView2 cache — the frontend keeps no state there) and
  ; left the data users actually care about behind. Runs after the
  ; template's CheckIfAppIsRunning, so the app is closed by now.
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    ; The uninstaller runs in the perMachine "all" context, where
    ; $LOCALAPPDATA means C:\ProgramData. Switch to the (elevated) user's
    ; own profile, same as the template does for its BUNDLEID cleanup
    ; right before this hook.
    SetShellVarContext current
    StrCpy $0 "$LOCALAPPDATA\fresh-box"
    ${If} ${FileExists} "$0\*.*"
      DetailPrint "Deleting fresh-box data ($0)..."
      ; NOT `RMDir /r`: this runs elevated, the directory is writable by
      ; the unprivileged user, and NSIS's RMDir /r follows junctions —
      ; verified: a junction planted inside the tree got its *target's*
      ; files deleted. That would let anyone who can write to this user
      ; profile turn the uninstall into an elevated delete of arbitrary
      ; files. `rd /s /q` removes a junction/symlink itself without
      ; descending into it (also verified, both for a link inside the
      ; tree and for the tree root being a link).
      nsExec::ExecToLog '"$SYSDIR\cmd.exe" /c rd /s /q "$0"'
      Pop $1
      DetailPrint "fresh-box data delete exit code: $1"
    ${EndIf}
  ${EndIf}
!macroend
