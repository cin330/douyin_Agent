; 抖音记忆助手 NSIS 安装/卸载钩子
; 约定：升级与卸载时始终保留用户数据目录（$INSTDIR\data），不删除聊天记录、画像、配置与本地模型缓存。

!macro NSIS_HOOK_PREUNINSTALL
  IfFileExists "$INSTDIR\data\*.*" 0 +2
    DetailPrint "保留用户数据目录：$INSTDIR\data（聊天记录、个人画像与配置不会被删除）"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Tauri 默认卸载流程仅删除安装清单内的程序文件，不递归删除 $INSTDIR\data。
  ; 若存在用户数据目录，明确提示保留位置，方便老用户重装后原地复用。
  IfFileExists "$INSTDIR\data\*.*" 0 +2
    DetailPrint "用户数据已完整保留于：$INSTDIR\data"
!macroend
