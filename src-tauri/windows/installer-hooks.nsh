; Additions to the Windows installer that Tauri generates.
; See https://v2.tauri.app/distribute/windows-installer/#extending-the-installer

!include "WinVer.nsh"

; Windows 10 22H2, the oldest version the app is tested on.
!define ULO_OLDEST_BUILD 19045

; Someone who opens the installer of another version is offered to uninstall the
; old one first, and Tauri runs its uninstaller as for good: the app would no
; longer open at sign-in, and lose its place in the Start menu. The installer
; leaves the uninstaller a note, which it takes for what "/UPDATE" says. The
; note is an environment variable, so nothing of it stays behind.
!define ULO_UPGRADE_NOTE "ULO_UPGRADE"
!define MUI_CUSTOMFUNCTION_GUIINIT NoteUpgrade

; Placed by Tauri among the pages, where its names are known already.
!macro NSIS_HOOK_PREFINISHPAGE
  Function NoteUpgrade
    Push $0
    ReadRegStr $0 SHCTX "${UNINSTKEY}" "DisplayVersion"
    ; With the same version the choice is between repairing and uninstalling.
    ${If} $0 != ""
    ${AndIf} $0 != "${VERSION}"
      System::Call 'kernel32::SetEnvironmentVariable(t "${ULO_UPGRADE_NOTE}", t "1")'
    ${EndIf}
    Pop $0
  FunctionEnd
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Push $0
  ReadEnvStr $0 "${ULO_UPGRADE_NOTE}"
  ; Whoever ticks "Delete the application data" wants a fresh start.
  ${If} $0 == "1"
  ${AndIf} $DeleteAppDataCheckboxState <> 1
    StrCpy $UpdateMode 1
  ${EndIf}
  Pop $0
!macroend

!macro NSIS_HOOK_PREINSTALL
  ${IfNot} ${AtLeastBuild} ${ULO_OLDEST_BUILD}
    MessageBox MB_OK|MB_ICONSTOP "${PRODUCTNAME} needs Windows 10 version 22H2 or later. Update Windows and run this installer again." /SD IDOK
    Abort
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Tauri's part removes the entry that starts the app at sign-in. Windows keeps
  ; a note beside it on whether the user has switched that entry off.
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${PRODUCTNAME}"
  ${EndIf}
!macroend
