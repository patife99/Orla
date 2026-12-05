function Get-OrlaProfilePath([string]$Override = $env:ORLA_HOME) {
    if ($Override) { return $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Override) }
    if ($env:LOCALAPPDATA) { return Join-Path $env:LOCALAPPDATA 'Orla-next' }
    if ($env:XDG_CACHE_HOME) { return Join-Path $env:XDG_CACHE_HOME 'Orla-next' }
    if ($env:HOME) { return Join-Path $env:HOME '.cache/Orla-next' }
    throw 'Cannot determine the Orla profile. Set ORLA_HOME.'
}

function Get-OrlaLegacyPath([string]$Name, [string]$Override = $env:ORLA_HOME) {
    if (-not $Override -and $env:LOCALAPPDATA) {
        $path = Join-Path (Join-Path $env:LOCALAPPDATA 'Orla-next') $Name
        if (Test-Path -LiteralPath $path) { return $path }
    }
}
