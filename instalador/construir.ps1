# Construye el instalador de Cota PDF (x64 + ARM64 en uno).
#
#   powershell -ExecutionPolicy Bypass -File instalador\construir.ps1
#
# Necesita Rust con los objetivos x86_64-pc-windows-msvc y
# aarch64-pc-windows-msvc, y Inno Setup 6.3 o posterior (ISCC.exe).
# Deja el instalador en instalador\salida\CotaPDF-<versión>-instalador.exe.

$ErrorActionPreference = 'Stop'
$raiz = Split-Path -Parent $PSScriptRoot
Set-Location $raiz

# Versión: la del Cargo.toml del espacio de trabajo.
$version = (Select-String -Path "$raiz\Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
Write-Host "Cota PDF $version"

$destino = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$raiz\target" }
$preparado = "$PSScriptRoot\preparado"
Remove-Item -Recurse -Force $preparado -ErrorAction SilentlyContinue

foreach ($par in @(@('x64', 'x86_64-pc-windows-msvc'), @('arm64', 'aarch64-pc-windows-msvc'))) {
    $nombre, $objetivo = $par
    Write-Host "Compilando para $nombre..."
    cargo build --release -p visor --target $objetivo
    if ($LASTEXITCODE -ne 0) { throw "falló la compilación para $nombre" }
    New-Item -ItemType Directory -Force "$preparado\$nombre" | Out-Null
    Copy-Item "$destino\$objetivo\release\visor.exe" "$preparado\$nombre\CotaPDF.exe"
}

# Inno Setup: en el PATH o en su carpeta habitual.
$iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
if (-not $iscc) {
    foreach ($c in @("${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe")) {
        if (Test-Path $c) { $iscc = $c; break }
    }
}
if (-not $iscc) { throw "No encuentro Inno Setup (ISCC.exe). Instálalo desde jrsoftware.org" }

& $iscc "/DAppVersion=$version" "$PSScriptRoot\cota.iss"
if ($LASTEXITCODE -ne 0) { throw "falló Inno Setup" }

# Also emit standalone portable executables (no installer, zero external DLLs).
New-Item -ItemType Directory -Force "$PSScriptRoot\salida" | Out-Null
Copy-Item "$preparado\x64\CotaPDF.exe" "$PSScriptRoot\salida\CotaPDF-$version-portable-x64.exe" -Force
Copy-Item "$preparado\arm64\CotaPDF.exe" "$PSScriptRoot\salida\CotaPDF-$version-portable-arm64.exe" -Force

Write-Host "Ready: $PSScriptRoot\salida\CotaPDF-$version-instalador.exe"
Write-Host "Ready: $PSScriptRoot\salida\CotaPDF-$version-portable-x64.exe"
Write-Host "Ready: $PSScriptRoot\salida\CotaPDF-$version-portable-arm64.exe"
