; RunLlama NSIS installer hooks (Tauri `bundle.windows.nsis.installerHooks`).
;
; Installs the `runllama` command line tool next to the app and offers to add
; the install folder to the current user's PATH. Nothing here needs
; administrator rights: the installer runs per user (installMode currentUser)
; and the PATH change is made in HKCU\Environment by runllama.exe itself
; (`runllama path add`), which keeps the value's type and every other entry.
;
; Silent installs: add /ADDTOPATH to the installer's command line to add it,
; otherwise PATH is left alone. The answer is remembered, so updates do not
; ask again.

!include "LogicLib.nsh"
!include "FileFunc.nsh"

!define RL_CLI_KEY "Software\Pikara\RunLlama"

!macro NSIS_HOOK_POSTINSTALL
  SetOutPath "$INSTDIR"
  ; Tauri copies this file next to installer.nsi (<target>\release\nsis\x64);
  ; scripts/stage-cli.mjs (beforeBundleCommand) has built <target>\release\runllama.exe.
  File "/oname=runllama.exe" "${__FILEDIR__}\..\..\runllama.exe"

  ClearErrors
  ${GetParameters} $R0
  ${GetOptions} $R0 "/ADDTOPATH" $R1
  ${IfNot} ${Errors}
    StrCpy $R2 "yes"
  ${Else}
    ReadRegStr $R2 HKCU "${RL_CLI_KEY}" "CliInPath"
    ${If} $R2 == ""
      ${If} ${Silent}
        StrCpy $R2 "no"
      ${Else}
        MessageBox MB_YESNO|MB_ICONQUESTION "Add the runllama command-line tool to PATH for your user account?$\r$\n(You can change this later with: runllama path add / runllama path remove)$\r$\n$\r$\n要把 runllama 命令列工具加入目前使用者的 PATH 嗎？$\r$\n（之後可用 runllama path add / runllama path remove 變更）" /SD IDNO IDYES rl_yes
        StrCpy $R2 "no"
        Goto rl_asked
        rl_yes:
        StrCpy $R2 "yes"
        rl_asked:
      ${EndIf}
    ${EndIf}
  ${EndIf}
  WriteRegStr HKCU "${RL_CLI_KEY}" "CliInPath" "$R2"
  ${If} $R2 == "yes"
    nsExec::ExecToLog '"$INSTDIR\runllama.exe" path add'
    Pop $R3
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; During an update the old version is removed first; keep PATH as it is.
  ClearErrors
  ${GetParameters} $R0
  ${GetOptions} $R0 "/UPDATE" $R1
  ${If} ${Errors}
    ${If} ${FileExists} "$INSTDIR\runllama.exe"
      nsExec::ExecToLog '"$INSTDIR\runllama.exe" path remove'
      Pop $R3
    ${EndIf}
    DeleteRegValue HKCU "${RL_CLI_KEY}" "CliInPath"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  Delete "$INSTDIR\runllama.exe"
  RMDir "$INSTDIR"
!macroend
