!macro NSIS_HOOK_POSTUNINSTALL
  RMDir /r "$LOCALAPPDATA\SkyPilot"
  RMDir /r "$LOCALAPPDATA\com.skypilot.desktop"
!macroend
