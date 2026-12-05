; Peeps installer hooks: Windows Firewall rules so other computers on the network can
; reach the app, done the same way as BeeBEEP's installer (per-machine install, run as
; administrator, rules tied to the program and allowed on every network profile).
; Every profile, because Windows labels offline networks ("Unidentified network") and its
; own Mobile Hotspot as Public, and a private-only rule blocks peers there.

!macro PEEPS_DELETE_RULES
  ; netsh doesn't replace a rule, it adds another: remove everything for this program first,
  ; plus the single rule older versions used, and any block rules Windows made
  ; when someone cancelled its "allow access?" prompt.
  nsExec::Exec 'netsh advfirewall firewall delete rule name=all program="$INSTDIR\${MAINBINARYNAME}.exe"'
  ; Peeps replaced HeziPeep (2026-12-03, a fresh start that doesn't talk to it), and HeziPeep
  ; replaced HeziBoop: their rules go too, so a leftover old copy isn't reachable.
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziPeep"'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziPeep (Discovery UDP-In)"'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziPeep (Connections UDP-In)"'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziPeep (Relay UDP-In)"'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziPeep (Out)"'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziBoop"'
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro PEEPS_DELETE_RULES
  ; Inbound: finding computers (discovery beacons) ...
  nsExec::Exec 'netsh advfirewall firewall add rule name="Peeps (Discovery UDP-In)" program="$INSTDIR\${MAINBINARYNAME}.exe" dir=in action=allow enable=yes protocol=UDP localport=45454-45457 profile=any'
  ; ... and connections (QUIC: chat, files, calls, screen sharing).
  nsExec::Exec 'netsh advfirewall firewall add rule name="Peeps (Connections UDP-In)" program="$INSTDIR\${MAINBINARYNAME}.exe" dir=in action=allow enable=yes protocol=UDP localport=45460-45463 profile=any'
  ; ... and the relay ports, used only when "Relay between networks" is on.
  nsExec::Exec 'netsh advfirewall firewall add rule name="Peeps (Relay UDP-In)" program="$INSTDIR\${MAINBINARYNAME}.exe" dir=in action=allow enable=yes protocol=UDP localport=45500-45999 profile=any'
  ; Outbound, for networks whose policy blocks outgoing traffic by default.
  nsExec::Exec 'netsh advfirewall firewall add rule name="Peeps (Out)" program="$INSTDIR\${MAINBINARYNAME}.exe" dir=out action=allow enable=yes profile=any'
  ; Windows keeps showing a program's old icon after a reinstall to the same place (pinned
  ; taskbar shortcuts especially): tell the shell icons changed and refresh its icon cache.
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  nsExec::Exec '"$SYSDIR\ie4uinit.exe" -show'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; "Delete the application data" also deletes this computer's identity: afterwards it is a
  ; new computer to everyone, and its old self stays in groups. Make sure that's meant.
  ; (Variables of Tauri's installer template; an update never deletes data.)
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    ; In the installer's language: chosen at runtime ($LANGUAGE is the Windows language id,
    ; 1037 = Hebrew), since this file may be included before the LANG_* constants exist.
    ${If} $LANGUAGE == 1037
      MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2|MB_RIGHT|MB_RTLREADING "מחיקת נתוני היישום מוחקת את השיחות שלך ונותנת למחשב הזה זהות חדשה: הקבוצות כבר לא יזהו אותו.$\n$\nכדי לשמור אותה, יש לבחור 'לא', לפתוח את Peeps ולגבות קודם דרך הגדרות > אודות > הזהות שלך > גיבוי.$\n$\nלמחוק את נתוני היישום בכל זאת?" /SD IDYES IDYES peeps_delete_ok
    ${Else}
      MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "Deleting the application data erases your chats and gives this computer a new identity: groups will no longer recognize it.$\n$\nTo keep it, choose No, open Peeps and use Settings > About > Your identity > Back up first.$\n$\nDelete the application data anyway?" /SD IDYES IDYES peeps_delete_ok
    ${EndIf}
    StrCpy $DeleteAppDataCheckboxState 0
    peeps_delete_ok:
  ${EndIf}
  !insertmacro PEEPS_DELETE_RULES
!macroend
