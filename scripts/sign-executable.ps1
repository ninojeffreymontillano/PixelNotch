param(
    [Parameter(Mandatory = $true)][string]$File,
    [Parameter(Mandatory = $true)][string]$CertificateBase64,
    [Parameter(Mandatory = $true)][string]$Password
)

$ErrorActionPreference = 'Stop'

$pfx = Join-Path $env:TEMP "pixelnotch-signing-$([guid]::NewGuid()).pfx"
try {
    [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($CertificateBase64))

    $kits = @(
        'C:\Program Files (x86)\Windows Kits\10\bin',
        'C:\Program Files\Windows Kits\10\bin'
    ) | Where-Object { Test-Path $_ }
    $sdk = $kits |
        ForEach-Object { Get-ChildItem $_ -Directory -ErrorAction SilentlyContinue } |
        Where-Object { Test-Path (Join-Path $_.FullName 'x64\signtool.exe') } |
        Sort-Object { [version]$_.Name } -Descending |
        Select-Object -First 1
    if (-not $sdk) {
        throw 'Windows 10 SDK signtool.exe was not found'
    }

    $signtool = Join-Path $sdk.FullName 'x64\signtool.exe'
    & $signtool sign `
        /fd SHA256 `
        /f $pfx `
        /p $Password `
        /tr 'http://timestamp.digicert.com' `
        /td SHA256 `
        /d 'PixelNotch' `
        $File
    if ($LASTEXITCODE -ne 0) {
        throw "signtool failed with exit code $LASTEXITCODE"
    }

    & $signtool verify /pa /v $File
    if ($LASTEXITCODE -ne 0) {
        throw "signed executable verification failed with exit code $LASTEXITCODE"
    }

    (Get-FileHash $File -Algorithm SHA256).Hash.ToLower() |
        Set-Content ([IO.Path]::ChangeExtension($File, 'sha256'))
} finally {
    Remove-Item -Force $pfx -ErrorAction SilentlyContinue
}
