$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
Push-Location $root
try {
    $target = 'x86_64-pc-windows-msvc'
    cargo build --locked --release --target $target -p native-app-desktop
    if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
    $metadata = cargo metadata --locked --offline --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot read workspace metadata' }
    $version = ($metadata.packages | Where-Object name -eq 'native-app-desktop').version
    $desktop = Join-Path $metadata.target_directory "$target/release/native-app-desktop.exe"
    foreach ($arguments in @("--update-self-test $version", '--package-self-test')) {
        $probe = Start-Process -FilePath $desktop -ArgumentList $arguments -Wait -PassThru
        if ($probe.ExitCode -ne 0) { throw "Offline package probe failed: $arguments" }
    }
    $destination = Join-Path $root 'dist/Native-windows-x64.exe'
    if (Test-Path -LiteralPath $destination) { throw 'Remove existing package before rebuilding' }
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $destination) | Out-Null
    Copy-Item -LiteralPath $desktop -Destination $destination
    Write-Host "Created $destination"
} finally { Pop-Location }
