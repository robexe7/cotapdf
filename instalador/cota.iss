; Instalador de Cota PDF (Inno Setup 6.3 o posterior).
;
; Un solo instalador para Windows x64 y Windows ARM64: copia el ejecutable
; que corresponde al equipo. Lo construye instalador\construir.ps1 (en local
; o en GitHub), que deja los dos .exe en instalador\preparado\{x64,arm64}.
;
; - Para el usuario actual sin pedir permisos de administrador, o para todos
;   los usuarios si se elige (y se tiene permiso).
; - Acceso directo en el menú Inicio (y en el escritorio si se marca).
; - Se ofrece para abrir PDF («Abrir con» y Aplicaciones predeterminadas),
;   sin quitarle los PDF al programa que ya los abre: eso lo decide el usuario.
; - Desinstalar lo quita todo menos los datos del usuario (firma guardada,
;   recuperación de trabajo sin guardar), que siguen en %APPDATA%\MotorPDF.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#define AppName "Cota PDF"
#define AppExe "CotaPDF.exe"
#define ProgId "CotaPDF.Documento"

[Setup]
AppId={{12F5F599-6D03-4815-A186-DBF2A5A36A56}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppName}
VersionInfoVersion={#AppVersion}
VersionInfoProductName={#AppName}
VersionInfoDescription=Instalador de {#AppName}
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
DisableWelcomePage=no
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible or arm64
ArchitecturesInstallIn64BitMode=x64compatible or arm64
MinVersion=10.0
OutputDir=salida
OutputBaseFilename=CotaPDF-{#AppVersion}-instalador
SetupIconFile=..\crates\visor\icono.ico
; Imágenes con el logo (tools\gen_icono.py): Setup elige la del tamaño de la pantalla.
WizardImageFile=imagenes\grande-100.bmp,imagenes\grande-150.bmp,imagenes\grande-200.bmp
WizardSmallImageFile=imagenes\pequena-100.bmp,imagenes\pequena-150.bmp,imagenes\pequena-200.bmp
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "escritorio"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; ARM64 nativo en equipos ARM (más rápido que emulado); x64 en el resto.
Source: "preparado\arm64\{#AppExe}"; DestDir: "{app}"; Check: IsArm64; Flags: ignoreversion
Source: "preparado\x64\{#AppExe}"; DestDir: "{app}"; Check: not IsArm64; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: escritorio

[Registry]
; Tipo de documento propio, con su icono y cómo abrirlo.
Root: HKA; Subkey: "Software\Classes\{#ProgId}"; ValueType: string; ValueData: "Documento PDF"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\{#ProgId}\DefaultIcon"; ValueType: string; ValueData: "{app}\{#AppExe},0"
Root: HKA; Subkey: "Software\Classes\{#ProgId}\shell\open\command"; ValueType: string; ValueData: """{app}\{#AppExe}"" ""%1"""
; «Abrir con» para los .pdf (sin cambiar el programa predeterminado).
Root: HKA; Subkey: "Software\Classes\.pdf\OpenWithProgids"; ValueType: string; ValueName: "{#ProgId}"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExe}"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#AppName}"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExe}\SupportedTypes"; ValueType: string; ValueName: ".pdf"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExe}\shell\open\command"; ValueType: string; ValueData: """{app}\{#AppExe}"" ""%1"""
; En Configuración → Aplicaciones predeterminadas.
Root: HKA; Subkey: "Software\{#AppName}"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\{#AppName}\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "{#AppName}"
Root: HKA; Subkey: "Software\{#AppName}\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Ver, editar y medir planos en PDF"
Root: HKA; Subkey: "Software\{#AppName}\Capabilities"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\{#AppExe},0"
Root: HKA; Subkey: "Software\{#AppName}\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pdf"; ValueData: "{#ProgId}"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "{#AppName}"; ValueData: "Software\{#AppName}\Capabilities"; Flags: uninsdeletevalue
; Para poder abrirlo escribiendo «CotaPDF» en Ejecutar.
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\{#AppExe}"; ValueType: string; ValueData: "{app}\{#AppExe}"; Flags: uninsdeletekey

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
