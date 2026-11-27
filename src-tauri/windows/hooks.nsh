; HeziPeep installer hooks: let other computers on the local network reach the app.
; The rule covers every network profile: Windows labels offline networks ("Unidentified
; network") and its own Mobile Hotspot as Public, and a private-only rule blocks them.
; (The installer runs as administrator, so it can add the firewall rule itself.)

!macro NSIS_HOOK_POSTINSTALL
  ; The app was called HeziBoop before; remove that rule if it's still there.
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziBoop"'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziPeep"'
  nsExec::Exec 'netsh advfirewall firewall add rule name="HeziPeep" dir=in action=allow program="$INSTDIR\${MAINBINARYNAME}.exe" enable=yes profile=any'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziPeep"'
!macroend
