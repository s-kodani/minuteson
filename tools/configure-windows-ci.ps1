param([switch]$ReportDevDrive)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'This configuration is limited to GitHub-hosted Actions runners.'
}

if ($ReportDevDrive) {
    $format = Get-Command Format-Volume -ErrorAction SilentlyContinue
    Write-Host "Dev Drive format option available: $($null -ne $format -and $format.Parameters.ContainsKey('DevDrive'))"
    & fsutil devdrv query
    Write-Host "Dev Drive query exit code: $LASTEXITCODE"
}

try {
    $status = Get-MpComputerStatus
    Write-Host "Defender real-time protection enabled: $($status.RealTimeProtectionEnabled)"
    if (-not $status.RealTimeProtectionEnabled) { exit 0 }

    $cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $npmCache = & npm.cmd config get cache --global
    if ($LASTEXITCODE -ne 0) { throw 'Unable to locate the npm cache.' }
    $paths = @($env:GITHUB_WORKSPACE, (Join-Path $cargo 'registry'), (Join-Path $cargo 'git'), $npmCache)
    $existing = (Get-MpPreference).ExclusionPath
    $missing = @($paths | Where-Object { $_ -and $_ -notin $existing })
    if ($missing.Count -gt 0) {
        Add-MpPreference -ExclusionPath $missing
    }
    $applied = (Get-MpPreference).ExclusionPath
    Write-Host "Requested Defender exclusions present: $(@($paths | Where-Object { $_ -in $applied }).Count)/$($paths.Count)"
} catch {
    Write-Warning "Could not configure Defender exclusions on this runner: $($_.Exception.Message)"
}
exit 0
