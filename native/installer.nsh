; Hooks for Tauri's NSIS template (tauri.conf.json, bundle.windows.nsis.installerHooks).
;
; A first install asks nothing: it installs for this user, makes both shortcuts and starts Loomward. The pages it
; skips only repeated those defaults, and the licence (loomward-license.txt beside the program) asks nobody to accept it in
; order to run the program. Over an earlier install the template still asks what to do with it and where to
; install; only the welcome and licence pages are gone there too. `/D=folder` still picks
; another folder; silent and updater runs (`/S`, `/P`) are unchanged.

Var LoomwardFirst

; The template has no hook between its variables and its first page, so the welcome page makes room for one.
; This runs once the window exists: after `.onInit` has read the switches, before the first page is asked for.
!macroundef MUI_PAGE_WELCOME
!macro MUI_PAGE_WELCOME
  !undef MUI_PAGE_CUSTOMFUNCTION_PRE
  Function LoomwardFirstInstall
    Push $0
    ReadRegStr $0 SHCTX "${UNINSTKEY}" "UninstallString"
    ${If} $0 == ""
    ${AndIf} $PassiveMode != 1
      StrCpy $PassiveMode 1
      StrCpy $LoomwardFirst 1
    ${EndIf}
    Pop $0
  FunctionEnd
!macroend
!define MUI_CUSTOMFUNCTION_GUIINIT LoomwardFirstInstall

!macro NSIS_HOOK_POSTINSTALL
  ${If} $LoomwardFirst = 1
    nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" ""
  ${EndIf}
!macroend
