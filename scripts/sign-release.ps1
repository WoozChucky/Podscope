#Requires -Version 7
<#
.SYNOPSIS
Signs the installer of a drafted release, so that Podscope can update to it.

.DESCRIPTION
Downloads the installer that the Release workflow attached to the draft, checks
that the workflow built it, signs it and adds latest.json to the draft. Installed
copies read that file once the release is published. The notes of the release are
copied into it, so finish them first.

The Release workflow runs this once a maintainer approves the release. Needs the GitHub CLI, `cargo install --locked cargo-packager`, and the key in
CARGO_PACKAGER_SIGN_PRIVATE_KEY and CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD.

.PARAMETER Publish
Publishes the release after signing it.

.PARAMETER Installer
Signs this file instead and writes latest.json next to it. Nothing is downloaded
or uploaded. For trying out updates, with -Url and -PublicKey.
#>
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [string]$Installer,
    [string]$Url = "https://github.com/WoozChucky/Podscope/releases/download/v$Version/Podscope-Setup.msi",
    [string]$PublicKey,
    [switch]$Publish
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$repo = 'WoozChucky/Podscope'

if (-not $env:CARGO_PACKAGER_SIGN_PRIVATE_KEY) { throw 'CARGO_PACKAGER_SIGN_PRIVATE_KEY is not set.' }
if (-not $PublicKey) {
    $source = Get-Content "$PSScriptRoot\..\crates\podscope-core\src\updates.rs" -Raw
    $PublicKey = [regex]::Match($source, 'const PUBLIC_KEY: &str =\s*"([^"]*)"').Groups[1].Value
    if (-not $PublicKey) { throw 'There is no public key in crates/podscope-core/src/updates.rs.' }
}

# Public keys and signatures are minisign files in base64. The second line starts
# with two bytes for the algorithm and eight for the id of the key.
function Get-KeyId([string]$Encoded) {
    $text = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Encoded))
    [Convert]::ToHexString([Convert]::FromBase64String($text.Split("`n")[1].Trim())[2..9])
}

function Get-MsiVersion([string]$Path) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $database = $installer.OpenDatabase($Path, 0)
    $view = $database.OpenView('SELECT `Value` FROM `Property` WHERE `Property` = ''ProductVersion''')
    $null = $view.Execute()
    $record = $view.Fetch()
    $record.StringData(1)
    $null = $view.Close()
    # The file stays open for as long as these exist.
    foreach ($object in $record, $view, $database, $installer) {
        $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($object)
    }
}

$folder = Join-Path ([IO.Path]::GetTempPath()) "podscope-release-$([guid]::NewGuid().ToString('N'))"
$null = New-Item -ItemType Directory $folder
try {
    $notes = ''
    $file = "$folder\Podscope-Setup.msi"
    if ($Installer) {
        Copy-Item $Installer $file
    }
    else {
        $release = gh release view "v$Version" --repo $repo --json body,isDraft | ConvertFrom-Json
        if (-not $release.isDraft) { throw "v$Version is published already." }
        $notes = $release.body
        gh release download "v$Version" --repo $repo --pattern Podscope-Setup.msi --dir $folder
        gh attestation verify $file --repo $repo --signer-workflow "$repo/.github/workflows/release.yml" --source-ref "refs/tags/v$Version"
    }
    $built = Get-MsiVersion $file
    if ($built -ne $Version) { throw "The installer is for version $built, not $Version." }

    cargo-packager signer sign $file | Out-Null
    $signature = [IO.File]::ReadAllText("$file.sig").Trim()
    if ((Get-KeyId $signature) -ne (Get-KeyId $PublicKey)) {
        throw 'This key does not belong to the public key in Podscope. Installed copies would refuse the update.'
    }

    $latest = "$folder\latest.json"
    [ordered]@{
        version   = $Version
        notes     = $notes
        pub_date  = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        platforms = @{ 'windows-x86_64' = [ordered]@{ url = $Url; signature = $signature; format = 'wix' } }
    } | ConvertTo-Json -Depth 5 | Set-Content $latest

    if ($Installer) {
        Copy-Item $latest (Split-Path (Resolve-Path $Installer))
        Write-Host 'Signed.'
    }
    else {
        gh release upload "v$Version" $latest --repo $repo --clobber
        if ($Publish) {
            gh release edit "v$Version" --draft=false --latest --repo $repo
            Write-Host 'Signed and published.'
        }
        else {
            Write-Host "Signed. Publish the draft when you are ready: gh release edit v$Version --draft=false --repo $repo"
        }
    }
}
finally {
    Remove-Item $folder -Recurse -Force
}
