; HeziPeep installer hooks: Windows Firewall rules so other computers on the network can
; reach the app, done the same way as BeeBEEP's installer (per-machine install, run as
; administrator, rules tied to the program and allowed on every network profile).
; Every profile, because Windows labels offline networks ("Unidentified network") and its
; own Mobile Hotspot as Public, and a private-only rule blocks peers there.

!macro HZP_DELETE_RULES
  ; netsh doesn't replace a rule, it adds another: remove everything for this program first,
  ; plus the single rule older versions (and HeziBoop) used, and any block rules Windows made
  ; when someone cancelled its "allow access?" prompt.
  nsExec::Exec 'netsh advfirewall firewall delete rule name=all program="$INSTDIR\${MAINBINARYNAME}.exe"'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziPeep"'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziBoop"'
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro HZP_DELETE_RULES
  ; Inbound: finding computers (discovery beacons) ...
  nsExec::Exec 'netsh advfirewall firewall add rule name="HeziPeep (Discovery UDP-In)" program="$INSTDIR\${MAINBINARYNAME}.exe" dir=in action=allow enable=yes protocol=UDP localport=45454-45457 profile=any'
  ; ... and connections (QUIC: chat, files, calls, screen sharing).
  nsExec::Exec 'netsh advfirewall firewall add rule name="HeziPeep (Connections UDP-In)" program="$INSTDIR\${MAINBINARYNAME}.exe" dir=in action=allow enable=yes protocol=UDP localport=45460-45463 profile=any'
  ; Outbound, for networks whose policy blocks outgoing traffic by default.
  nsExec::Exec 'netsh advfirewall firewall add rule name="HeziPeep (Out)" program="$INSTDIR\${MAINBINARYNAME}.exe" dir=out action=allow enable=yes profile=any'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro HZP_DELETE_RULES
!macroend
