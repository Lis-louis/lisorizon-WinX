; インストーラーに足す処理（UTF-8）。PATH の読み書きは NSIS では長い PATH を切ってしまうので、アプリに任せる

; アプリが動いていなくても、ほかのプログラム（ウイルス対策など）が実行ファイルをつかんでいると、
; Tauri の確かめ（再起動マネージャー）は「アプリが動いている」とみなして中止し、ずっと更新できない。
; つかまれていても名前は変えられることが多いので、古いファイルをどけてから新しいものを置く。
; アプリが本当に動いているときは何もしない（あとの確かめが、閉じるかをたずねる）
Var LzOld

!macro LZ_CLEAN_OLD
  Delete "$INSTDIR\${MAINBINARYNAME}.exe.*.old"
  Delete "$INSTDIR\bin\lisorizon.exe.*.old"
!macroend

!macro LZ_MOVE_ASIDE
  Push $0
  StrCpy $LzOld ""
  !insertmacro LZ_CLEAN_OLD
  nsis_tauri_utils::FindProcess "${MAINBINARYNAME}.exe"
  Pop $0
  ${If} $0 <> 0
    System::Call 'kernel32::GetTickCount() i .r0'
    StrCpy $LzOld "$0.old"
    Rename "$INSTDIR\${MAINBINARYNAME}.exe" "$INSTDIR\${MAINBINARYNAME}.exe.$LzOld"
    ; 端末で開いたままの CLI があっても、新しいものに替える
    Rename "$INSTDIR\bin\lisorizon.exe" "$INSTDIR\bin\lisorizon.exe.$LzOld"
  ${EndIf}
  ClearErrors
  Pop $0
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro LZ_MOVE_ASIDE
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; 新しいファイルを置けなかったら、古いものを戻す（使えなくなるのを防ぐ）
  ${If} $LzOld != ""
    ${IfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
      Rename "$INSTDIR\${MAINBINARYNAME}.exe.$LzOld" "$INSTDIR\${MAINBINARYNAME}.exe"
    ${EndIf}
    ${IfNot} ${FileExists} "$INSTDIR\bin\lisorizon.exe"
      Rename "$INSTDIR\bin\lisorizon.exe.$LzOld" "$INSTDIR\bin\lisorizon.exe"
    ${EndIf}
  ${EndIf}
  ; まだつかまれていて消せないものは、次の更新で消す
  !insertmacro LZ_CLEAN_OLD
  ClearErrors
  ; lisorizon コマンドを PATH に入れる（設定で外していれば何もしない）。結果は logs\cli.log
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --register-cli' $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --unregister-cli' $0
  ${EndIf}
  !insertmacro LZ_CLEAN_OLD
!macroend
