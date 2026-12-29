Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
AllowSkipFiles off

!include "x64.nsh"
!include "MUI2.nsh"

Name "ebobo"
OutFile "../../dist/ebobo-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\ebobo"
VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=1033 "ProductName" "ebobo"
VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "FileDescription" "ebobo Setup"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Copyright ebobo contributors"

!define MUI_ICON "ebobo.ico"
!define MUI_UNICON "ebobo.ico"
!define MUI_COMPONENTSPAGE_NODESC
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\ebobo.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\ebobo"
!define PROTOCOL "Software\Classes\ebobo"
!define OPEN_COMMAND '"$INSTDIR\ebobo.exe" --invite "%1"'

Function .onInit
    ${IfNot} ${RunningX64}
        MessageBox MB_OK|MB_ICONSTOP "ebobo requires 64-bit Windows." /SD IDOK
        Abort
    ${EndIf}
FunctionEnd

Section "ebobo ${VERSION} and Start menu shortcut"
    SectionIn RO
    SetOutPath "$INSTDIR"
    File "../../dist/windows/ebobo.exe"
    File "../../LICENSE"
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    CreateShortcut "$SMPROGRAMS\ebobo.lnk" "$INSTDIR\ebobo.exe"

    WriteRegStr HKCU "${UNINSTALL}" "DisplayName" "ebobo"
    WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "${UNINSTALL}" "DisplayIcon" '"$INSTDIR\ebobo.exe",0'
    WriteRegStr HKCU "${UNINSTALL}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegStr HKCU "${UNINSTALL}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
    WriteRegDWORD HKCU "${UNINSTALL}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINSTALL}" "NoRepair" 1

    WriteRegStr HKCU "${PROTOCOL}" "" "URL:ebobo invitation"
    WriteRegStr HKCU "${PROTOCOL}" "URL Protocol" ""
    WriteRegStr HKCU "${PROTOCOL}\DefaultIcon" "" '"$INSTDIR\ebobo.exe",0'
    WriteRegStr HKCU "${PROTOCOL}\shell\open\command" "" '${OPEN_COMMAND}'
    System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
SectionEnd

Section "Desktop shortcut"
    CreateShortcut "$DESKTOP\ebobo.lnk" "$INSTDIR\ebobo.exe"
    WriteRegDWORD HKCU "${UNINSTALL}" "DesktopShortcut" 1
SectionEnd

Section "Uninstall"
    ; Leave the registration intact if Windows still has the executable open.
    retry:
    ClearErrors
    Delete "$INSTDIR\ebobo.exe"
    ${If} ${Errors}
        MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Could not remove ebobo.exe. Close ebobo and retry." /SD IDCANCEL IDRETRY retry
        SetErrorLevel 1
        Abort
    ${EndIf}

    ReadRegStr $0 HKCU "${PROTOCOL}\shell\open\command" ""
    StrCmp $0 '${OPEN_COMMAND}' 0 keep_protocol
    DeleteRegKey HKCU "${PROTOCOL}"
    System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
    keep_protocol:
    ReadRegStr $0 HKCU "${UNINSTALL}" "InstallLocation"
    ${If} $0 == "$INSTDIR"
        ReadRegDWORD $1 HKCU "${UNINSTALL}" "DesktopShortcut"
        ${If} $1 == 1
            Delete "$DESKTOP\ebobo.lnk"
        ${EndIf}
        Delete "$SMPROGRAMS\ebobo.lnk"
        DeleteRegKey HKCU "${UNINSTALL}"
    ${EndIf}
    Delete "$INSTDIR\LICENSE"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
SectionEnd
