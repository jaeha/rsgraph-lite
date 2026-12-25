<#
Release build of everything into dist\ on Windows.
  .\build.ps1             dist\: rsgraph-app.exe, the rsgraph and rsgraph-mcp commands, and the
                          C library (rsgraph_c.dll plus its import and static libraries) with include\rsgraph.h
  .\build.ps1 -Package    the same, plus dist\rsGraph-<version>-windows.zip
#>
param(
    [switch]$Package,
    [switch]$Help
)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

# Also accept build.sh's spellings (--package, --help); reject anything else.
foreach ($arg in $args) {
    switch ($arg) {
        '--package' { $Package = $true }
        { $_ -in '--help', '-h' } { $Help = $true }
        default { [Console]::Error.WriteLine("unknown option: $arg (try -Help)"); exit 2 }
    }
}

if ($Help) {
    (Get-Content $PSCommandPath -TotalCount 6 | Select-Object -Skip 1 -First 4) -join "`n"
    exit 0
}

if ($env:OS -ne 'Windows_NT') {
    Write-Error 'build.ps1 builds for Windows; on macOS run ./build.sh, elsewhere: cargo build --release'
    exit 1
}

# cargo reports progress on stderr, which Windows PowerShell 5.1 turns into errors under 'Stop'.
$ErrorActionPreference = 'Continue'
cargo build --release --workspace
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$ErrorActionPreference = 'Stop'

$dist = 'dist'
$release = 'target\release'
New-Item -ItemType Directory -Force "$dist\include" | Out-Null

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value

# The app. (Not "rsGraph.exe": Windows file names ignore case, so it would overwrite rsgraph.exe.)
Copy-Item "$release\rsgraph-app.exe" $dist -Force

# Command-line tools and the C library.
Copy-Item "$release\rsgraph.exe", "$release\rsgraph-mcp.exe" $dist -Force
# Import and static libraries are named by toolchain: MSVC .lib, GNU (MinGW) lib*.a.
$clib = 'rsgraph_c.dll', 'rsgraph_c.dll.lib', 'rsgraph_c.lib', 'librsgraph_c.dll.a', 'librsgraph_c.a' |
    Where-Object { Test-Path "$release\$_" }
if ($clib -notcontains 'rsgraph_c.dll') { throw "rsgraph_c.dll was not built" }
Copy-Item ($clib | ForEach-Object { "$release\$_" }) $dist -Force
Copy-Item 'tools\rsgraph-capi\include\rsgraph.h' "$dist\include\" -Force

if ($Package) {
    $zip = "$dist\rsGraph-$version-windows.zip"
    if (Test-Path $zip) { Remove-Item $zip -Force }
    $items = @('rsgraph-app.exe', 'rsgraph.exe', 'rsgraph-mcp.exe') + $clib + 'include' |
        ForEach-Object { Join-Path $dist $_ }
    Compress-Archive -Path ($items + 'LICENSE') -DestinationPath $zip
}

Write-Host "Built ${dist}:"
Get-ChildItem $dist | Format-Table Name, Length, LastWriteTime -AutoSize
