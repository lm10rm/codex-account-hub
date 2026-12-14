[CmdletBinding()]
param(
    [switch]$Sign,
    [switch]$VerifyOnly,
    [string]$Thumbprint = $env:HUB_SIGN_THUMBPRINT,
    [string]$TimestampUrl = $env:HUB_TIMESTAMP_URL
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $version = (Get-Content package.json -Raw | ConvertFrom-Json).version
    $tauri = Get-Content src-tauri/tauri.conf.json -Raw | ConvertFrom-Json
    $lock = Get-Content package-lock.json -Raw | ConvertFrom-Json -AsHashtable
    $manifest = Get-Content src-tauri/Cargo.toml -Raw
    if ($version -notmatch '^\d+\.\d+\.\d+$' -or $version -ne $tauri.version -or $version -ne $lock.version -or
        $manifest -notmatch '(?m)^version = "([^"]+)"' -or $Matches[1] -ne $version) { throw 'Project versions must agree' }
    if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -cne "v$version") { throw 'Tag and package version differ' }
    $filename = "Codex Account Hub_${version}_x64-setup.exe"
    $installer = Join-Path 'src-tauri/target/release/bundle/nsis' $filename
    $binary = 'src-tauri/target/release/codex-account-hub.exe'
    $arguments = @('run','desktop:build','--','--ci')
    if ($Sign) {
        $Thumbprint = "$Thumbprint".Replace(' ','').ToUpperInvariant()
        if ($Thumbprint -notmatch '^[0-9A-F]{40}$') { throw 'Provide a Windows signing certificate thumbprint' }
        if (!$VerifyOnly) {
            $cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$Thumbprint"
            if (!$cert.HasPrivateKey -or $cert.NotAfter -le (Get-Date) -or $cert.NotBefore -gt (Get-Date)) {
                throw 'A current code-signing certificate with a private key is required'
            }
            if ($TimestampUrl -notmatch '^https://[^\s]+$') { throw 'An HTTPS timestamp URL is required' }
            $config = @{bundle=@{windows=@{certificateThumbprint=$Thumbprint; digestAlgorithm='sha256'; timestampUrl=$TimestampUrl}}}
            $configPath = Join-Path $PWD "src-tauri/target/sign-$PID.json"
            New-Item -ItemType Directory -Force -Path 'src-tauri/target' | Out-Null
            $config | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $configPath -Encoding utf8NoBOM
            $arguments += @('--config',$configPath)
        }
    }
    if (!$VerifyOnly) {
        cargo metadata --manifest-path src-tauri/Cargo.toml --no-deps --locked --format-version 1 | Out-Null
        if ($LASTEXITCODE -ne 0) {throw 'Cargo metadata check failed'}
        npm.cmd @arguments
        if ($LASTEXITCODE -ne 0) {throw 'Desktop build failed'}
    }
    foreach ($path in @($binary,$installer)) {
        $info = Get-Item -LiteralPath $path
        if ($info.Length -lt 100000 -or $info.VersionInfo.ProductVersion -ne $version) {
            throw "Unexpected version or invalid file in $path"
        }
        if ($Sign) {
            $signature = Get-AuthenticodeSignature -LiteralPath $info.FullName
            if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $Thumbprint -or !$signature.TimeStamperCertificate) {
                throw "Required Authenticode signature or timestamp missing in $path"
            }
        }
    }
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $installer).Hash.ToLowerInvariant()
    "$hash  $filename" | Set-Content -LiteralPath "$installer.sha256" -Encoding ascii
    Write-Output "Verified $filename (signing required = $Sign)"
    Write-Output $hash
} finally {
    Pop-Location
}
