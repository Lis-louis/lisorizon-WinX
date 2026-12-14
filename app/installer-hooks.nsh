; インストーラーに足す処理（UTF-8）。PATH の読み書きは NSIS では長い PATH を切ってしまうので、アプリに任せる

!macro NSIS_HOOK_POSTINSTALL
  ; lisorizon コマンドを PATH に入れる（設定で外していれば何もしない）。結果は logs\cli.log
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --register-cli' $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --unregister-cli' $0
  ${EndIf}
!macroend
