; Lumen installer hooks (per user, HKCU).
; - Explorer "Open in Lumen" on folders.
; - "Open with" registration for every supported extension. Lumen never makes itself the default app:
;   the `.<ext>` default value is never written, only an OpenWithProgids entry.
; - Registered application with capabilities, so Windows' Default apps page lists Lumen and the
;   user can make it the default for all its types (Lumen's "Set as default app..." opens that page).

!define LUMEN_PROGID "Lumen.Media"
!define LUMEN_CLASSES "Software\Classes"

; The single list of supported extensions; install and uninstall both expand it.
!macro LUMEN_FOR_EACH_EXT _MACRO
  ; images
  !insertmacro ${_MACRO} "jpg"
  !insertmacro ${_MACRO} "jpeg"
  !insertmacro ${_MACRO} "png"
  !insertmacro ${_MACRO} "webp"
  !insertmacro ${_MACRO} "gif"
  !insertmacro ${_MACRO} "avif"
  !insertmacro ${_MACRO} "bmp"
  !insertmacro ${_MACRO} "jxl"
  !insertmacro ${_MACRO} "heic"
  !insertmacro ${_MACRO} "heif"
  ; video
  !insertmacro ${_MACRO} "mp4"
  !insertmacro ${_MACRO} "webm"
  !insertmacro ${_MACRO} "mov"
  !insertmacro ${_MACRO} "mkv"
  !insertmacro ${_MACRO} "avi"
  !insertmacro ${_MACRO} "wmv"
  !insertmacro ${_MACRO} "m4v"
  !insertmacro ${_MACRO} "m2ts"
  !insertmacro ${_MACRO} "m2t"
  !insertmacro ${_MACRO} "mpg"
  !insertmacro ${_MACRO} "mpeg"
  !insertmacro ${_MACRO} "m2v"
  !insertmacro ${_MACRO} "vob"
  !insertmacro ${_MACRO} "flv"
  !insertmacro ${_MACRO} "f4v"
  !insertmacro ${_MACRO} "3gp"
  !insertmacro ${_MACRO} "3g2"
  !insertmacro ${_MACRO} "ogv"
  !insertmacro ${_MACRO} "asf"
  !insertmacro ${_MACRO} "divx"
  !insertmacro ${_MACRO} "mxf"
  ; audio
  !insertmacro ${_MACRO} "mp3"
  !insertmacro ${_MACRO} "aac"
  !insertmacro ${_MACRO} "m4a"
  !insertmacro ${_MACRO} "flac"
  !insertmacro ${_MACRO} "wav"
  !insertmacro ${_MACRO} "ogg"
  !insertmacro ${_MACRO} "opus"
  !insertmacro ${_MACRO} "m4b"
  !insertmacro ${_MACRO} "oga"
  !insertmacro ${_MACRO} "weba"
  !insertmacro ${_MACRO} "wma"
  !insertmacro ${_MACRO} "aif"
  !insertmacro ${_MACRO} "aiff"
  !insertmacro ${_MACRO} "aifc"
  !insertmacro ${_MACRO} "amr"
  !insertmacro ${_MACRO} "mp2"
  !insertmacro ${_MACRO} "mka"
  !insertmacro ${_MACRO} "caf"
!macroend

!macro LUMEN_REGISTER_EXT _EXT
  WriteRegStr HKCU "${LUMEN_CLASSES}\.${_EXT}\OpenWithProgids" "${LUMEN_PROGID}" ""
  WriteRegStr HKCU "${LUMEN_CLASSES}\Applications\${MAINBINARYNAME}.exe\SupportedTypes" ".${_EXT}" ""
!macroend

!macro LUMEN_CAPABILITY_EXT _EXT
  WriteRegStr HKCU "Software\Lumen\Capabilities\FileAssociations" ".${_EXT}" "${LUMEN_PROGID}"
!macroend

!macro LUMEN_UNREGISTER_EXT _EXT
  DeleteRegValue HKCU "${LUMEN_CLASSES}\.${_EXT}\OpenWithProgids" "${LUMEN_PROGID}"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Folder context menu
  WriteRegStr HKCU "${LUMEN_CLASSES}\Directory\shell\Lumen" "" "Open in Lumen"
  WriteRegStr HKCU "${LUMEN_CLASSES}\Directory\shell\Lumen" "Icon" "$INSTDIR\${MAINBINARYNAME}.exe"
  WriteRegStr HKCU "${LUMEN_CLASSES}\Directory\shell\Lumen\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'

  ; ProgID used by the Open with entries
  WriteRegStr HKCU "${LUMEN_CLASSES}\${LUMEN_PROGID}" "" "Lumen"
  WriteRegStr HKCU "${LUMEN_CLASSES}\${LUMEN_PROGID}\DefaultIcon" "" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr HKCU "${LUMEN_CLASSES}\${LUMEN_PROGID}\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'

  ; Application registration
  WriteRegStr HKCU "${LUMEN_CLASSES}\Applications\${MAINBINARYNAME}.exe" "FriendlyAppName" "Lumen"
  WriteRegStr HKCU "${LUMEN_CLASSES}\Applications\${MAINBINARYNAME}.exe\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'

  !insertmacro LUMEN_FOR_EACH_EXT LUMEN_REGISTER_EXT

  ; Default apps: capabilities and the registered application
  WriteRegStr HKCU "Software\Lumen\Capabilities" "ApplicationName" "Lumen"
  WriteRegStr HKCU "Software\Lumen\Capabilities" "ApplicationDescription" "View, sort and edit photos, videos and music."
  WriteRegStr HKCU "Software\Lumen\Capabilities" "ApplicationIcon" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  !insertmacro LUMEN_FOR_EACH_EXT LUMEN_CAPABILITY_EXT
  WriteRegStr HKCU "Software\RegisteredApplications" "Lumen" "Software\Lumen\Capabilities"

  ; SHCNE_ASSOCCHANGED
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  DeleteRegKey HKCU "${LUMEN_CLASSES}\Directory\shell\Lumen"
  !insertmacro LUMEN_FOR_EACH_EXT LUMEN_UNREGISTER_EXT
  DeleteRegKey HKCU "${LUMEN_CLASSES}\${LUMEN_PROGID}"
  DeleteRegKey HKCU "${LUMEN_CLASSES}\Applications\${MAINBINARYNAME}.exe"
  DeleteRegValue HKCU "Software\RegisteredApplications" "Lumen"
  DeleteRegKey HKCU "Software\Lumen\Capabilities"
  DeleteRegKey /ifempty HKCU "Software\Lumen"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

; App data lives in %LOCALAPPDATA%\Lumen (src-tauri/src/lib.rs data_dir), which is also the default
; per-user $INSTDIR, so the built-in "delete app data" (which only removes $LOCALAPPDATA\<bundle id>)
; misses it and the final RMDir "$INSTDIR" fails on the leftovers. Only Lumen's own files are
; removed by name, never the folder recursively, so a custom install folder cannot lose user files.
; The variable names match Tauri's generated installer.nsi (Section Uninstall).
!macro NSIS_HOOK_POSTUNINSTALL
  ; Add-ons are programs and models Lumen fetched, not the user's data: they always go.
  ${If} $UpdateMode <> 1
    SetShellVarContext current
    RMDir /r "$LOCALAPPDATA\Lumen\addons"
  ${EndIf}
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    SetShellVarContext current
    RMDir /r "$LOCALAPPDATA\Lumen\thumbs"
    RMDir /r "$LOCALAPPDATA\Lumen\video"
    RMDir /r "$LOCALAPPDATA\Lumen\audio"
    Delete "$LOCALAPPDATA\Lumen\lumen.db"
    Delete "$LOCALAPPDATA\Lumen\lumen.db-wal"
    Delete "$LOCALAPPDATA\Lumen\lumen.db-shm"
    RMDir "$LOCALAPPDATA\Lumen"
    RMDir "$INSTDIR"
  ${EndIf}
!macroend
