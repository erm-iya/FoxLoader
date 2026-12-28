param(
    [switch]$ExtensionOnly,
    [switch]$Offline
)

$ErrorActionPreference = "Stop"

$AppVersion = "1.6.0"
$OutputDir = "ReleaseOutput"
$BundleStaging = "ZipBundle"
$InstallerDir = "ReleaseBundle"
$ZipName = "FoxLoader_v${AppVersion}_Windows_x64.zip"
$ExtZipName = "FoxLoader_Extension_${AppVersion}.zip"

function Build-ExtensionZip {
    param([string]$DestinationZip)
    $stage = Join-Path ([System.IO.Path]::GetTempPath()) ("foxloader-ext-stage-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    try {
        Copy-Item -Path "extension\*" -Destination $stage -Recurse -Force
        # Keep Firefox manifest separate so the Chromium/CWS package validates cleanly.
        $ffManifest = Join-Path $stage "manifest.firefox.json"
        if (Test-Path $ffManifest) { Remove-Item -Force $ffManifest }

        if (Test-Path $DestinationZip) { Remove-Item -Force $DestinationZip }
        Compress-Archive -Path "$stage\*" -DestinationPath $DestinationZip -Force
    } finally {
        Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
    }
}

Write-Host "Building FoxLoader Extension ZIP ($ExtZipName)..."
Build-ExtensionZip -DestinationZip $ExtZipName
Write-Host "Extension ZIP generated: $ExtZipName"

if ($ExtensionOnly) {
    Write-Host "ExtensionOnly mode finished cleanly."
    exit 0
}

Write-Host "Cleaning stale outputs ($OutputDir, $InstallerDir, $BundleStaging, $ZipName)..."
foreach ($dir in @($OutputDir, $InstallerDir, $BundleStaging)) {
    if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
}
if (Test-Path $ZipName) { Remove-Item -Force $ZipName }

$cargoFlags = @("build", "--release", "--locked", "--manifest-path", "core/Cargo.toml")
if ($Offline) { $cargoFlags += "--offline" }
Write-Host "Building Rust Core (Release, production build)..."
& cargo @cargoFlags
if ($LASTEXITCODE -ne 0) { throw "Rust core release build failed with exit code $LASTEXITCODE" }

$coreExe = "target\release\ermiya-core.exe"
if (-not (Test-Path $coreExe)) { throw "Production core binary missing at $coreExe" }
$coreVer = (& $coreExe --version | Out-String).Trim()
Write-Host "Built core: $coreVer"
if ($coreVer -match "isolated test harness") {
    throw "Refusing to package a test-harness core binary!"
}
if ($coreVer -notmatch [regex]::Escape("v$AppVersion")) {
    throw "Core version mismatch: expected v$AppVersion, got '$coreVer'"
}

$publishArgs = @("publish", "windows\ErmiyaDesktop.csproj", "-c", "Release", "-p:Platform=x64")
if ($Offline) { $publishArgs += "--no-restore" }
Write-Host "Publishing Windows WinUI 3 (Release x64)..."
& dotnet @publishArgs
if ($LASTEXITCODE -ne 0) { throw "WinUI publish failed with exit code $LASTEXITCODE" }

New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null

$publishDir = "windows\bin\Release\net8.0-windows10.0.26100.0\win-x64\publish"
if (-not (Test-Path $publishDir)) {
    $publishDir = "windows\bin\x64\Release\net8.0-windows10.0.26100.0\win-x64\publish"
}
if (-not (Test-Path $publishDir)) {
    throw "Publish output directory not found: $publishDir"
}

Write-Host "Copying Windows UI & Rust Core..."
Copy-Item -Path "$publishDir\*" -Destination $OutputDir -Recurse -Force
Copy-Item -Path $coreExe -Destination $OutputDir -Force
Copy-Item -Path "windows\Assets" -Destination "$OutputDir\Assets" -Recurse -Force
Copy-Item -Path "logo.png" -Destination $OutputDir -Force
Copy-Item -Path "windows\native_host_manifest.json" -Destination $OutputDir -Force
Copy-Item -Path "LICENSE" -Destination $OutputDir -Force
Copy-Item -Path "THIRD_PARTY_NOTICES.md" -Destination $OutputDir -Force

# Native messaging registration script that checks manifest presence before touching HKCU.
$registerScript = @"
@echo off
setlocal
set MANIFEST_PATH=%~dp0native_host_manifest.json
if not exist "%MANIFEST_PATH%" (
    echo ERROR: native_host_manifest.json was not found next to this script.
    echo Aborting without overwriting existing browser registrations.
    exit /b 1
)
echo Registering FoxLoader Native Messaging Host...
reg add "HKCU\Software\Google\Chrome\NativeMessagingHosts\com.ermiya.downloadmanager" /ve /t REG_SZ /d "%MANIFEST_PATH%" /f || exit /b 1
reg add "HKCU\Software\Microsoft\Edge\NativeMessagingHosts\com.ermiya.downloadmanager" /ve /t REG_SZ /d "%MANIFEST_PATH%" /f || exit /b 1
reg add "HKCU\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.ermiya.downloadmanager" /ve /t REG_SZ /d "%MANIFEST_PATH%" /f || exit /b 1
echo Registered successfully!
pause
"@
Set-Content -Path "$OutputDir\register_browser_integration.bat" -Value $registerScript

Copy-Item -Path "extension" -Destination "$OutputDir\extension" -Recurse -Force
Build-ExtensionZip -DestinationZip "$OutputDir\extension.zip"

Write-Host "Compiling Inno Setup Installer (clean $InstallerDir)..."
$isccPath = "C:\Program Files\Inno Setup 7\ISCC.exe"
if (-not (Test-Path $isccPath)) {
    $isccPath = (Get-ChildItem "C:\Program Files*\Inno Setup*" -Recurse -Filter "ISCC.exe" -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
}
if (-not (Test-Path "installer.iss")) {
    throw "installer.iss not found in repository root."
}
if (-not ($isccPath -and (Test-Path $isccPath))) {
    throw "ISCC.exe not found! Install Inno Setup 7 before packaging full Windows installer."
}
& $isccPath "installer.iss"
if ($LASTEXITCODE -ne 0) { throw "ISCC failed with exit code $LASTEXITCODE" }

$setupExe = "$InstallerDir\FoxLoader_Setup_v${AppVersion}.exe"
if (-not (Test-Path $setupExe)) {
    throw "Expected installer executable missing after ISCC: $setupExe"
}

New-Item -ItemType Directory -Force -Path $BundleStaging | Out-Null
Copy-Item $setupExe -Destination "$BundleStaging\" -Force
Copy-Item "$OutputDir\native_host_manifest.json" -Destination "$BundleStaging\" -Force
Copy-Item "$OutputDir\ermiya-core.exe" -Destination "$BundleStaging\" -Force
Copy-Item "extension" -Destination "$BundleStaging\extension" -Recurse -Force
Copy-Item "$OutputDir\register_browser_integration.bat" -Destination "$BundleStaging\" -Force
Copy-Item "LICENSE" -Destination "$BundleStaging\" -Force
Copy-Item "THIRD_PARTY_NOTICES.md" -Destination "$BundleStaging\" -Force

$commitSha = (git rev-parse HEAD 2>$null | Out-String).Trim()
$guide = @"
FoxLoader v$AppVersion — Installation Guide
Commit: $commitSha

1. Run FoxLoader_Setup_v${AppVersion}.exe to install FoxLoader Desktop and ermiya-core.exe.
2. Browser Extension:
   - Chromium (Chrome / Edge / Brave): Open chrome://extensions (or edge://extensions), enable Developer Mode, and click "Load unpacked" -> select the bundled extension\ folder.
   - Firefox: Use extension\manifest.firefox.json as manifest.json when loading temporarily or signing for AMO.
3. Native Messaging:
   - Run register_browser_integration.bat ONLY after verifying native_host_manifest.json sits next to it and updating allowed_origins / browser_extension_id for your extension ID.
"@
Set-Content -Path "$BundleStaging\INSTALL_GUIDE.txt" -Value $guide

$manifestFiles = Get-ChildItem -Path $BundleStaging -Recurse -File | ForEach-Object {
    [ordered]@{
        path = $_.FullName.Substring((Resolve-Path $BundleStaging).Path.Length + 1).Replace("\", "/")
        size = $_.Length
        sha256 = (Get-FileHash -Algorithm SHA256 -Path $_.FullName).Hash.ToLowerInvariant()
    }
}
$buildManifest = [ordered]@{
    product = "FoxLoader"
    version = $AppVersion
    commit = $commitSha
    built_at_utc = (Get-Date).ToUniversalTime().ToString("o")
    core_version = $coreVer
    files = $manifestFiles
}
($buildManifest | ConvertTo-Json -Depth 5) | Set-Content -Path "$BundleStaging\BUILD_MANIFEST.json"

Write-Host "Zipping Final Clean Release Bundle ($ZipName)..."
if (Get-Command 7z -ErrorAction SilentlyContinue) {
    7z a -tzip -mx=9 $ZipName ".\$BundleStaging\*" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "7z failed with exit code $LASTEXITCODE" }
} else {
    Compress-Archive -Path "$BundleStaging\*" -DestinationPath $ZipName -Force
}

Remove-Item -Recurse -Force $BundleStaging -ErrorAction SilentlyContinue
Write-Host "Done! Output is $ZipName"
