; Custom NSIS script for XtraPlus-Desktop (electron-builder assisted installer)
; - Branded Welcome page (shows custom dark-purple sidebar)
; - Interactive Shortcuts page (Desktop & Start Menu checkboxes, both checked by default)
; - Clean shortcut removal on uninstall while preserving user data & Twitch session

!ifndef BUILD_UNINSTALLER
  Var OptCreateDesktopShortcut
  Var OptCreateStartMenuShortcut
  Var ShortcutsDialog
  Var ShortcutsDesktopCheckbox
  Var ShortcutsStartMenuCheckbox
!endif

!macro customHeader
  ShowInstDetails show
  !ifndef BUILD_UNINSTALLER
    LangString XTRA_WELCOME_TITLE ${LANG_FRENCH} "Bienvenue dans XtraPlus-Desktop v${VERSION}"
    LangString XTRA_WELCOME_TEXT ${LANG_FRENCH} "Cet assistant va installer XtraPlus-Desktop v${VERSION} sur votre ordinateur.$\r$\n$\r$\nVous pourrez choisir librement le dossier d'installation ainsi que les raccourcis à créer (Bureau et Menu Démarrer).$\r$\n$\r$\nCliquez sur Suivant pour continuer."
    LangString XTRA_SC_HEADER_TITLE ${LANG_FRENCH} "Options de raccourcis"
    LangString XTRA_SC_HEADER_SUB ${LANG_FRENCH} "Choisissez où créer les raccourcis de XtraPlus-Desktop."
    LangString XTRA_SC_INTRO ${LANG_FRENCH} "Sélectionnez les raccourcis à créer lors de l'installation :"
    LangString XTRA_SC_DESKTOP ${LANG_FRENCH} "Créer un raccourci sur le Bureau"
    LangString XTRA_SC_STARTMENU ${LANG_FRENCH} "Créer un raccourci dans le Menu Démarrer"
    LangString XTRA_SC_NOTE ${LANG_FRENCH} "Note : si vous avez déjà utilisé XtraPlus Desktop sur ce PC, votre compte Twitch et tous vos réglages seront automatiquement conservés."
    LangString XTRA_LOG_PREP ${LANG_FRENCH} "Préparation de l'installation de XtraPlus-Desktop..."
    LangString XTRA_LOG_DIR ${LANG_FRENCH} "Dossier de destination : $INSTDIR"
    LangString XTRA_LOG_EXTRACT ${LANG_FRENCH} "Extraction de l'application (moteur vidéo Electron + backend Rust)..."
    LangString XTRA_LOG_EXTRACTED ${LANG_FRENCH} "Fichiers de XtraPlus-Desktop installés avec succès."
    LangString XTRA_LOG_SC_START ${LANG_FRENCH} "Création du raccourci dans le Menu Démarrer..."
    LangString XTRA_LOG_SC_DESK ${LANG_FRENCH} "Création du raccourci sur le Bureau..."
    LangString XTRA_LOG_DONE ${LANG_FRENCH} "Installation de XtraPlus-Desktop terminée !"

    LangString XTRA_WELCOME_TITLE ${LANG_ENGLISH} "Welcome to XtraPlus-Desktop v${VERSION}"
    LangString XTRA_WELCOME_TEXT ${LANG_ENGLISH} "This wizard will install XtraPlus-Desktop v${VERSION} on your computer.$\r$\n$\r$\nYou will be able to choose the installation folder and which shortcuts to create (Desktop and Start Menu).$\r$\n$\r$\nClick Next to continue."
    LangString XTRA_SC_HEADER_TITLE ${LANG_ENGLISH} "Shortcut Options"
    LangString XTRA_SC_HEADER_SUB ${LANG_ENGLISH} "Choose where to create XtraPlus-Desktop shortcuts."
    LangString XTRA_SC_INTRO ${LANG_ENGLISH} "Select the shortcuts you want to create during installation:"
    LangString XTRA_SC_DESKTOP ${LANG_ENGLISH} "Create a Desktop shortcut"
    LangString XTRA_SC_STARTMENU ${LANG_ENGLISH} "Create a Start Menu shortcut"
    LangString XTRA_SC_NOTE ${LANG_ENGLISH} "Note: if you already used XtraPlus Desktop on this PC, your Twitch account and all settings will be automatically preserved."
    LangString XTRA_LOG_PREP ${LANG_ENGLISH} "Preparing XtraPlus-Desktop installation..."
    LangString XTRA_LOG_DIR ${LANG_ENGLISH} "Destination folder: $INSTDIR"
    LangString XTRA_LOG_EXTRACT ${LANG_ENGLISH} "Extracting application files (Electron video engine + Rust backend)..."
    LangString XTRA_LOG_EXTRACTED ${LANG_ENGLISH} "XtraPlus-Desktop files installed successfully."
    LangString XTRA_LOG_SC_START ${LANG_ENGLISH} "Creating Start Menu shortcut..."
    LangString XTRA_LOG_SC_DESK ${LANG_ENGLISH} "Creating Desktop shortcut..."
    LangString XTRA_LOG_DONE ${LANG_ENGLISH} "XtraPlus-Desktop installation completed!"
  !endif
!macroend

!ifndef BUILD_UNINSTALLER
  !macro customInit
    ; On silent / automated updates, preserve whichever shortcuts the user actually kept
    ; instead of recreating a Desktop or Start Menu shortcut they intentionally deleted.
    ${if} ${Silent}
    ${orIf} ${isUpdated}
      ${if} ${FileExists} "$DESKTOP\${SHORTCUT_NAME}.lnk"
        StrCpy $OptCreateDesktopShortcut "1"
      ${else}
        StrCpy $OptCreateDesktopShortcut "0"
      ${endIf}
      ${if} ${FileExists} "$SMPROGRAMS\${SHORTCUT_NAME}.lnk"
        StrCpy $OptCreateStartMenuShortcut "1"
      ${else}
        StrCpy $OptCreateStartMenuShortcut "0"
      ${endIf}
    ${else}
      StrCpy $OptCreateDesktopShortcut "1"
      StrCpy $OptCreateStartMenuShortcut "1"
    ${endIf}
  !macroend

  !macro customWelcomePage
    Function XtraWelcomePagePre
      ${if} ${isUpdated}
      ${orIf} ${UAC_IsInnerInstance}
        Abort
      ${endIf}
    FunctionEnd

    !define MUI_WELCOMEPAGE_TITLE_3LINES
    !define MUI_WELCOMEPAGE_TITLE "$(XTRA_WELCOME_TITLE)"
    !define MUI_WELCOMEPAGE_TEXT "$(XTRA_WELCOME_TEXT)"
    !define MUI_PAGE_CUSTOMFUNCTION_PRE XtraWelcomePagePre
    !insertmacro MUI_PAGE_WELCOME
  !macroend

  !macro customPageAfterChangeDir
    Page custom XtraShortcutsPageCreate XtraShortcutsPageLeave

    Function XtraShortcutsPageCreate
      ${if} ${isUpdated}
        Abort
      ${endIf}

      !insertmacro MUI_HEADER_TEXT "$(XTRA_SC_HEADER_TITLE)" "$(XTRA_SC_HEADER_SUB)"

      nsDialogs::Create 1018
      Pop $ShortcutsDialog
      ${if} $ShortcutsDialog == error
        Abort
      ${endIf}

      ${NSD_CreateLabel} 0u 4u 100% 16u "$(XTRA_SC_INTRO)"
      Pop $0

      ${NSD_CreateCheckbox} 12u 28u 260u 14u "$(XTRA_SC_DESKTOP)"
      Pop $ShortcutsDesktopCheckbox
      ${if} $OptCreateDesktopShortcut == "1"
        ${NSD_SetState} $ShortcutsDesktopCheckbox ${BST_CHECKED}
      ${else}
        ${NSD_SetState} $ShortcutsDesktopCheckbox ${BST_UNCHECKED}
      ${endIf}

      ${NSD_CreateCheckbox} 12u 48u 260u 14u "$(XTRA_SC_STARTMENU)"
      Pop $ShortcutsStartMenuCheckbox
      ${if} $OptCreateStartMenuShortcut == "1"
        ${NSD_SetState} $ShortcutsStartMenuCheckbox ${BST_CHECKED}
      ${else}
        ${NSD_SetState} $ShortcutsStartMenuCheckbox ${BST_UNCHECKED}
      ${endIf}

      ${NSD_CreateLabel} 0u 92u 100% 34u "$(XTRA_SC_NOTE)"
      Pop $0

      nsDialogs::Show
    FunctionEnd

    Function XtraShortcutsPageLeave
      ${NSD_GetState} $ShortcutsDesktopCheckbox $0
      ${if} $0 == ${BST_CHECKED}
        StrCpy $OptCreateDesktopShortcut "1"
      ${else}
        StrCpy $OptCreateDesktopShortcut "0"
      ${endIf}

      ${NSD_GetState} $ShortcutsStartMenuCheckbox $0
      ${if} $0 == ${BST_CHECKED}
        StrCpy $OptCreateStartMenuShortcut "1"
      ${else}
        StrCpy $OptCreateStartMenuShortcut "0"
      ${endIf}
    FunctionEnd

    ; Show live installation log right as the InstFiles page appears (overrides electron-builder's hidden details)
    Function XtraInstFilesShow
      SetDetailsView show
      SetDetailsPrint both
      DetailPrint "$(XTRA_LOG_PREP)"
      DetailPrint "$(XTRA_LOG_DIR)"
      DetailPrint "$(XTRA_LOG_EXTRACT)"
    FunctionEnd
    !define MUI_PAGE_CUSTOMFUNCTION_SHOW XtraInstFilesShow
  !macroend

  !macro customInstall
    SetDetailsView show
    SetDetailsPrint both
    DetailPrint "$(XTRA_LOG_EXTRACTED)"

    ${if} $OptCreateStartMenuShortcut == "1"
      DetailPrint "$(XTRA_LOG_SC_START)"
      CreateShortCut "$newStartMenuLink" "$appExe" "" "$appExe" 0 "" "" "${APP_DESCRIPTION}"
      ClearErrors
      WinShell::SetLnkAUMI "$newStartMenuLink" "${APP_ID}"
      StrCpy $launchLink "$newStartMenuLink"
    ${else}
      ; Ensure --force-run silent updates can still relaunch the app when Start Menu shortcut is omitted
      StrCpy $launchLink "$appExe"
    ${endIf}

    ${if} $OptCreateDesktopShortcut == "1"
    ${andIfNot} ${isNoDesktopShortcut}
      DetailPrint "$(XTRA_LOG_SC_DESK)"
      CreateShortCut "$newDesktopLink" "$appExe" "" "$appExe" 0 "" "" "${APP_DESCRIPTION}"
      ClearErrors
      WinShell::SetLnkAUMI "$newDesktopLink" "${APP_ID}"
      System::Call 'Shell32::SHChangeNotify(i 0x8000000, i 0, i 0, i 0)'
    ${endIf}

    DetailPrint "$(XTRA_LOG_DONE)"
  !macroend
!endif

!macro customUnInstall
  ; Ensure any lingering Rust sidecar process is stopped before removing/replacing files
  nsExec::Exec 'taskkill /F /IM xtra-backend.exe'
  Pop $0

  ${ifNot} ${isKeepShortcuts}
    ${if} ${FileExists} "$oldDesktopLink"
      WinShell::UninstShortcut "$oldDesktopLink"
      Delete "$oldDesktopLink"
    ${endIf}

    ${if} ${FileExists} "$oldStartMenuLink"
      WinShell::UninstShortcut "$oldStartMenuLink"
      Delete "$oldStartMenuLink"
    ${endIf}
  ${endIf}
!macroend
