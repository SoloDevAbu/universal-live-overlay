; Additions to the Windows installer that Tauri generates.
; See https://v2.tauri.app/distribute/windows-installer/#extending-the-installer

!include "WinVer.nsh"

; Windows 10 22H2, the oldest version the app is tested on.
!define ULO_OLDEST_BUILD 19045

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
