param([Parameter(Mandatory=$true)][string]$ExePath)
& (Join-Path $PSScriptRoot 'verify-v18.ps1') -ExePath $ExePath -Capture
