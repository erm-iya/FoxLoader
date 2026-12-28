param(
    [ValidateSet('Baseline', 'Strict')]
    [string]$Mode = 'Baseline',
    [switch]$Offline,
    [string]$TargetDir = "$env:TEMP\opencode\fox-m0-ci",
    [string]$HarnessDir = "$env:TEMP\opencode\fox-m0-harness",
    [switch]$SkipWinuiBuild
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

function Assert-ZeroTestGuard {
    param(
        [string]$Label,
        [int]$Count,
        [int]$Minimum = 1
    )
    if ($Count -lt $Minimum) {
        throw "ZERO-TEST GUARD FAILED [$Label]: expected at least $Minimum tests, ran $Count."
    }
    Write-Host "GUARD OK [$Label]: $Count test(s)" -ForegroundColor Green
}

function Parse-NodeTestSummary {
    param([string]$Output)
    $tests = 0; $pass = 0; $fail = 0
    if ($Output -match '(?m)^ℹ tests (\d+)\r?$') { $tests = [int]$Matches[1] }
    if ($Output -match '(?m)^ℹ pass (\d+)\r?$') { $pass = [int]$Matches[1] }
    if ($Output -match '(?m)^ℹ fail (\d+)\r?$') { $fail = [int]$Matches[1] }
    return [pscustomobject]@{ Tests = $tests; Pass = $pass; Fail = $fail }
}

function Invoke-NativeCaptured {
    param([scriptblock]$Command)
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $text = & $Command 2>&1 | ForEach-Object { $_.ToString() } | Out-String
        return [pscustomobject]@{ Output = $text; ExitCode = $LASTEXITCODE }
    } finally {
        $ErrorActionPreference = $prev
    }
}

$cargoFlags = @('--locked')
if ($Offline) { $cargoFlags += '--offline' }

Write-Host "=== Commit & Workspace ===" -ForegroundColor Cyan
$commit = (git rev-parse HEAD).Trim()
Write-Host "HEAD: $commit (Mode=$Mode, Offline=$Offline)"

# 1. Rust unit & integration tests (non-harness build)
Write-Host "`n=== [1/6] Rust Core Unit & Integration Tests ===" -ForegroundColor Cyan
$rustRes = Invoke-NativeCaptured { cargo test --workspace @cargoFlags --target-dir $TargetDir }
$rustOut = $rustRes.Output
$rustExit = $rustRes.ExitCode
Write-Host $rustOut
if ($rustExit -ne 0) { throw "cargo test failed with exit code $rustExit" }

$rustSuites = [regex]::Matches($rustOut, 'Running (?:unittests ([^\s]+)|tests\\([^\s]+)).*?\r?\n\s*running (\d+) tests', 'Singleline')
$totalRust = 0
foreach ($m in $rustSuites) {
    $name = if ($m.Groups[1].Success) { $m.Groups[1].Value } else { $m.Groups[2].Value }
    $count = [int]$m.Groups[3].Value
    $totalRust += $count
    if ($name -in @('src\lib.rs', 'contracts.rs', 'storage.rs')) {
        Assert-ZeroTestGuard -Label "rust:$name" -Count $count -Minimum 1
    }
}
Assert-ZeroTestGuard -Label "rust:total" -Count $totalRust -Minimum 1

# 2. Extension L1 tests (must remain intact)
Write-Host "`n=== [2/6] Extension L1 Tests ===" -ForegroundColor Cyan
$extRes = Invoke-NativeCaptured { npm.cmd test --prefix tests/extension }
$extOut = $extRes.Output
$extExit = $extRes.ExitCode
Write-Host $extOut
if ($extExit -ne 0) { throw "extension L1 tests failed with exit code $extExit" }
$extStats = Parse-NodeTestSummary $extOut
Assert-ZeroTestGuard -Label "extension:L1" -Count $extStats.Tests -Minimum 10
if ($extStats.Fail -ne 0) { throw "extension:L1 had $($extStats.Fail) failures" }

# 3. Extension manifest, contract, handoff & media/a11y tests
Write-Host "`n=== [3/6] Extension Full Suite (L1 + Contracts + Handoff + Media/A11y) ===" -ForegroundColor Cyan
$extContractRes = Invoke-NativeCaptured { npm.cmd run test:all --prefix tests/extension }
$extContractOut = $extContractRes.Output
$extContractExit = $extContractRes.ExitCode
Write-Host $extContractOut
if ($extContractExit -ne 0) { throw "extension full suite failed with exit code $extContractExit" }
$extContractStats = Parse-NodeTestSummary $extContractOut
Assert-ZeroTestGuard -Label "extension:all" -Count $extContractStats.Tests -Minimum 22
if ($extContractStats.Fail -ne 0) { throw "extension:all had $($extContractStats.Fail) failures" }

# 4. WinUI build + offline non-interactive tests
Write-Host "`n=== [4/6] WinUI Build & Non-Interactive Tests ===" -ForegroundColor Cyan
if (-not $SkipWinuiBuild) {
    $buildArgs = @('build', 'windows/ErmiyaDesktop.csproj', '-c', 'Release', '-p:Platform=x64')
    if ($Offline) { $buildArgs += '--no-restore' }
    $buildRes = Invoke-NativeCaptured { dotnet @buildArgs }
    Write-Host $buildRes.Output
    if ($buildRes.ExitCode -ne 0) { throw "WinUI Release x64 build failed with exit code $($buildRes.ExitCode)" }
}
if (-not (Test-Path 'tests\winui\obj\project.assets.json')) {
    $restoreArgs = @('restore', 'tests/winui/FoxLoader.WinuiTests.csproj')
    if ($Offline) { $restoreArgs += @('--source', "$env:USERPROFILE\.nuget\packages") }
    $restRes = Invoke-NativeCaptured { dotnet @restoreArgs }
    Write-Host $restRes.Output
    if ($restRes.ExitCode -ne 0) { throw "winui test project restore failed with exit code $($restRes.ExitCode)" }
}
$winuiRes = Invoke-NativeCaptured { dotnet run --project tests/winui/FoxLoader.WinuiTests.csproj --no-restore -- --suite non-interactive }
$winuiOut = $winuiRes.Output
$winuiExit = $winuiRes.ExitCode
Write-Host $winuiOut
if ($winuiExit -ne 0) { throw "winui non-interactive tests failed with exit code $winuiExit" }
if ($winuiOut -match 'SUMMARY \[winui-non-interactive\] total=(\d+) pass=(\d+) fail=(\d+)') {
    Assert-ZeroTestGuard -Label "winui:non-interactive" -Count ([int]$Matches[1]) -Minimum 5
    if ([int]$Matches[3] -ne 0) { throw "winui:non-interactive had $($Matches[3]) failures" }
} else {
    throw "winui:non-interactive summary missing"
}

$winuiReproRes = Invoke-NativeCaptured { dotnet run --project tests/winui/FoxLoader.WinuiTests.csproj --no-build -- --suite repro }
Write-Host $winuiReproRes.Output

# 5. Build isolated test-harness binary in dedicated directory (never packaged)
Write-Host "`n=== [5/6] Isolated Test-Harness Build & HTTP Scenarios ===" -ForegroundColor Cyan
$harnessRes = Invoke-NativeCaptured { cargo build @cargoFlags -p ermiya-core --features test-harness --target-dir $HarnessDir }
Write-Host $harnessRes.Output
if ($harnessRes.ExitCode -ne 0) { throw "test-harness build failed with exit code $($harnessRes.ExitCode)" }
$env:FOXLOADER_TEST_CORE = Join-Path $HarnessDir 'debug\ermiya-core.exe'

$scenRes = Invoke-NativeCaptured { node --test --test-concurrency=1 tests/core/scenarios.test.cjs }
$scenOut = $scenRes.Output
$scenExit = $scenRes.ExitCode
Write-Host $scenOut
$scenStats = Parse-NodeTestSummary $scenOut
Assert-ZeroTestGuard -Label "core:scenarios" -Count $scenStats.Tests -Minimum 10
if ($scenExit -ne 0 -or $scenStats.Fail -ne 0) {
    throw "core:scenarios failed (exit=$scenExit, fail=$($scenStats.Fail))"
}

# 6. Critical P0 regression reproductions (C01-C06)
Write-Host "`n=== [6/6] Critical P0 Regression Suite (C01-C06) ===" -ForegroundColor Cyan
$regRes = Invoke-NativeCaptured { node --test --test-concurrency=1 tests/core/regressions.test.cjs }
$regOut = $regRes.Output
$regExit = $regRes.ExitCode
Write-Host $regOut
$regStats = Parse-NodeTestSummary $regOut
Assert-ZeroTestGuard -Label "core:regressions" -Count $regStats.Tests -Minimum 8

# Distinguish expected assertion failures (bug reproduced) from infrastructure errors.
$infraErrors = [regex]::Matches($regOut, 'Refusing a production core|Fixture timed out|HTTP fixture request budget|ECONNREFUSED|ECONNRESET|Core exited prematurely|panicked at|Array buffer allocation failed|spawnSync .* UNKNOWN|Command failed:.*--version')
if ($infraErrors.Count -gt 0) {
    throw "Infrastructure failure detected in regressions suite ($($infraErrors.Count) match(es)); refusing to treat as bug reproduction."
}

if ($Mode -eq 'Strict') {
    if ($regExit -ne 0 -or $regStats.Fail -ne 0) {
        throw "STRICT MODE FAILED: $($regStats.Fail) critical regression(s) still failing."
    }

    Write-Host "`n=== [7/7] Extended M1-M7 Core Suites ===" -ForegroundColor Cyan
    foreach ($suiteFile in @(
        'tests/core/m1_preservation.test.cjs',
        'tests/core/m2_transfer.test.cjs',
        'tests/core/m3_queues_network.test.cjs',
        'tests/core/p2_integration.test.cjs',
        'tests/core/p4_features.test.cjs'
    )) {
        $sRes = Invoke-NativeCaptured { node --test --test-concurrency=1 $suiteFile }
        Write-Host $sRes.Output
        $sStats = Parse-NodeTestSummary $sRes.Output
        Assert-ZeroTestGuard -Label $suiteFile -Count $sStats.Tests -Minimum 3
        if ($sRes.ExitCode -ne 0 -or $sStats.Fail -ne 0) {
            throw "STRICT MODE FAILED in $suiteFile (exit=$($sRes.ExitCode), fail=$($sStats.Fail))"
        }
    }

    Write-Host "`nRESULT: STRICT PASS — all suites green." -ForegroundColor Green
} else {
    Write-Host "`nRESULT: BASELINE VERIFIED (commit=$commit)" -ForegroundColor Yellow
    Write-Host "  Rust core tests       : $totalRust passed"
    Write-Host "  Extension L1 tests    : $($extStats.Pass)/$($extStats.Tests) passed"
    Write-Host "  Extension contracts   : $($extContractStats.Pass)/$($extContractStats.Tests) passed"
    Write-Host "  WinUI non-interactive : checked"
    Write-Host "  Core HTTP scenarios   : $($scenStats.Pass)/$($scenStats.Tests) passed"
    Write-Host "  P0 regressions (C01-6): $($regStats.Pass) passed (fixed), $($regStats.Fail) reproduced (expected baseline failure), 0 infra errors"
}
