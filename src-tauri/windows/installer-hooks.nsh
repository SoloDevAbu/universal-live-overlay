; Additions to the Windows installer that Tauri generates.
; See https://v2.tauri.app/distribute/windows-installer/#extending-the-installer

!include "WinVer.nsh"

; Windows 10 22H2, the oldest version the app is tested on.
!define ULO_OLDEST_BUILD 19045

; Someone who opens the installer of another version is offered to uninstall the
; old one first, and Tauri runs its uninstaller as for good. The app would no
; longer open at sign-in, and at its next start take that for the user's wish.
; So the installer looks before that whether it does, and puts the entry back.
!define ULO_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define ULO_APPROVED_KEY "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"
!define MUI_CUSTOMFUNCTION_GUIINIT RememberSignIn
Var OpensAtSignIn

; Tauri ends the running app, and with it the helpers of AI agents, which are the
; same program. Windows can keep the file of a program that has ended for another
; moment, and the installer would stop with an error about it. So this does what
; Tauri does, and then waits until the file is free. Tauri finds nothing to end
; after that.
!macro ULO_END_THE_APP prefix
  Function ${prefix}EndTheApp
    Push $0
    Push $1
    Push $2
    Push $3
    !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
    ; 15 seconds.
    ${For} $1 1 75
      ${IfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
        ${ExitFor}
      ${EndIf}
      ClearErrors
      FileOpen $0 "$INSTDIR\${MAINBINARYNAME}.exe" a
      ${IfNot} ${Errors}
        FileClose $0
        ${ExitFor}
      ${EndIf}
      Sleep 200
    ${Next}
    ClearErrors
    Pop $3
    Pop $2
    Pop $1
    Pop $0
  FunctionEnd
!macroend

; Tauri places this among the pages, where its names are known already.
!macro NSIS_HOOK_PREFINISHPAGE
  !insertmacro ULO_END_THE_APP ""
  !insertmacro ULO_END_THE_APP "un."

  Function RememberSignIn
    Push $0
    Push $1
    ReadRegStr $0 HKCU "${ULO_RUN_KEY}" "${PRODUCTNAME}"
    ${If} $0 != ""
      StrCpy $OpensAtSignIn 1
      ; An odd first byte says that the user has switched the entry off in the
      ; list of Windows. Then it stays away.
      System::Alloc 64
      Pop $0
      System::Call 'advapi32::RegGetValueW(p 0x80000001, w "${ULO_APPROVED_KEY}", w "${PRODUCTNAME}", i 8, p 0, p r0, *i 64) i .r1'
      ${If} $1 = 0
        System::Call '*$0(&i1 .r1)'
        IntOp $1 $1 & 1
        ${If} $1 = 1
          StrCpy $OpensAtSignIn 0
        ${EndIf}
      ${EndIf}
      System::Free $0
    ${EndIf}
    Pop $1
    Pop $0
  FunctionEnd
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Without the settings, because the user had them deleted with the old version,
  ; the app starts afresh.
  ${If} $OpensAtSignIn = 1
  ${AndIf} ${FileExists} "$APPDATA\${BUNDLEID}\app.db"
    ; As src-tauri/src/startup.rs has it; the app writes it again when it starts.
    WriteRegStr HKCU "${ULO_RUN_KEY}" "${PRODUCTNAME}" '"$INSTDIR\${MAINBINARYNAME}.exe" --autostart'
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  ${IfNot} ${AtLeastBuild} ${ULO_OLDEST_BUILD}
    MessageBox MB_OK|MB_ICONSTOP "${PRODUCTNAME} needs Windows 10 version 22H2 or later. Update Windows and run this installer again." /SD IDOK
    Abort
  ${EndIf}
  Call EndTheApp
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Call un.EndTheApp
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Tauri's part removes the entry that starts the app at sign-in. Windows keeps
  ; a note beside it on whether the user has switched that entry off.
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "${ULO_APPROVED_KEY}" "${PRODUCTNAME}"
  ${EndIf}
!macroend
