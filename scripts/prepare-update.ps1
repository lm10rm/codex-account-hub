[CmdletBinding()]
param([switch]$LocalKey)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$previousKey = $env:TAURI_SIGNING_PRIVATE_KEY
$previousPassword = $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $version = (Get-Content package.json -Raw | ConvertFrom-Json).version
    $tag = "v$version"
    $repo = 'lm10rm/codex-account-hub'
    if ($tag -cnotmatch '^v\d+\.\d+\.\d+$') { throw 'Expected a stable version' }
    if ($env:GITHUB_ACTIONS -and ($env:GITHUB_REF -cne "refs/tags/$tag" -or
        $env:GITHUB_REPOSITORY -ne $repo -or $LocalKey)) { throw 'Unexpected release source' }
    $source = "src-tauri/target/release/bundle/nsis/Codex Account Hub_${version}_x64-setup.exe"
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $source).Hash.ToLowerInvariant()
    if ((Get-Item -LiteralPath $source).VersionInfo.ProductVersion -ne $version -or
        (Get-Content -LiteralPath "$source.sha256" -Raw).Trim() -cne "$hash  $([IO.Path]::GetFileName($source))") {
        throw 'Run package-windows.ps1 first to verify the final installer'
    }
    $notesFile = "docs/releases/$tag.md"
    $notes = if (Test-Path -LiteralPath $notesFile) {
        (Get-Content -LiteralPath $notesFile -Raw -Encoding utf8).Trim()
    } else { "Codex Account Hub $tag · Windows x64" }
    # Stable ASCII asset names keep GitHub's filename normalization out of the URL.
    $name = "Codex-Account-Hub_${version}_x64-setup.exe"
    $output = New-Item -ItemType Directory -Force -Path "src-tauri/target/updates/$tag"
    $asset = Join-Path $output.FullName $name
    Copy-Item -LiteralPath $source -Destination $asset
    if ($LocalKey) {
        $path = Join-Path $HOME '.tauri/codex-account-hub.key.dpapi'
        $secure = ConvertTo-SecureString -String (Get-Content -LiteralPath $path -Raw)
        $env:TAURI_SIGNING_PRIVATE_KEY = ConvertFrom-SecureString $secure -AsPlainText
        $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = ''
    }
    if (!$env:TAURI_SIGNING_PRIVATE_KEY) { throw 'Missing TAURI_SIGNING_PRIVATE_KEY' }
    try {
        & ./node_modules/.bin/tauri.cmd signer sign $asset | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'Updater signing failed' }
    } finally {
        $env:TAURI_SIGNING_PRIVATE_KEY = $null
        $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = $null
    }
    $signature = (Get-Content -LiteralPath "$asset.sig" -Raw).Trim()
    "$hash  $name" | Set-Content -LiteralPath "$asset.sha256" -Encoding ascii
    $manifest = [ordered]@{
        version = $version
        notes = $notes
        pub_date = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
        platforms = @{
            'windows-x86_64' = @{
                signature = $signature
                url = "https://github.com/$repo/releases/download/$tag/$name"
            }
        }
    }
    $manifest | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $output.FullName 'latest.json') -Encoding utf8NoBOM
    # Exercise the real updater with this exact manifest and installer, without installing it.
    cargo test --locked --manifest-path src-tauri/Cargo.toml --lib updates::tests::signed_release_roundtrip -- --exact --ignored |
        Tee-Object -Variable verification
    if ($LASTEXITCODE -ne 0 -or !($verification -match 'test result: ok\. 1 passed;')) {
        throw 'Signed update verification failed. Do not release these files.'
    }
    Write-Output "Verified signed update in $($output.FullName)"
} finally {
    $env:TAURI_SIGNING_PRIVATE_KEY = $previousKey
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = $previousPassword
    Pop-Location
}
