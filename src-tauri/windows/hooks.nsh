; HeziBoop installer hooks: let other computers on private/work networks reach the app.
; (The installer runs as administrator, so it can add the firewall rule itself.)

!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziBoop"'
  nsExec::Exec 'netsh advfirewall firewall add rule name="HeziBoop" dir=in action=allow program="$INSTDIR\${MAINBINARYNAME}.exe" enable=yes profile=private,domain'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'netsh advfirewall firewall delete rule name="HeziBoop"'
!macroend
