; Hooks of the Windows installer of tuxhub.

; Before tuxhub is removed (not when it is updated): Systems, shipped with
; tuxhub, removes the helper it may have set up, after asking for
; administrator rights. A failure never stops the removal; the settings and
; history of Systems stay.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    ExecWait '"$INSTDIR\systems\tuxhub-systems.exe" package-remove'
  ${EndIf}
!macroend
