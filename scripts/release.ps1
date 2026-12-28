<#
.SYNOPSIS
Deja en dist\ las dos aplicaciones y el servidor para Linux.

.DESCRIPTION
Las aplicaciones quedan con la dirección del servidor adentro: para cambiarla hay
que volver a hacerlas. Tarda unos 5 minutos, y la primera vez bastante más.

.PARAMETER Server
La dirección del servidor, por ejemplo wss://nx.midominio.com/ws

.EXAMPLE
powershell -ExecutionPolicy Bypass -File scripts\release.ps1 -Server wss://nx.midominio.com/ws
#>
param([Parameter(Mandatory)] [string] $Server)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'parts.ps1')

if ($Server -cnotmatch '^wss://') {
    Write-Host "La dirección tiene que empezar con wss:// (es la que va cifrada). Llegó: $Server" -ForegroundColor Red
    exit 1
}
if ($Server -cnotmatch '^wss://[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?(:[0-9]{1,5})?/ws$') {
    Write-Host "Falta algo en la dirección. Es así: wss://nx.midominio.com/ws. Llegó: $Server" -ForegroundColor Red
    exit 1
}

$dist = Join-Path $Root 'dist'
$linux = 'x86_64-unknown-linux-musl'
$programs = [ordered]@{
    'nx-client.exe'     = 'target\release\nx-client.exe'
    'nx-technician.exe' = 'target\release\nx-technician.exe'
    'nx-server'         = "target\$linux\release\nx-server"
}

function Test-Parts([object[]] $Parts) {
    if (Invoke-Parts $Parts) { throw 'No se pudo: dist\ no tiene programas nuevos.' }
}

try {
    # What is there from another time must not look like the result of this one.
    $null = New-Item -ItemType Directory -Force $dist
    $old = @(@($programs.Keys) + 'SHA256SUMS.txt' | ForEach-Object { Join-Path $dist $_ } | Where-Object { Test-Path $_ })
    # All or none: one that is running cannot be deleted, nor opened to write.
    foreach ($file in $old) {
        try { [IO.File]::Open($file, 'Open', 'ReadWrite', 'None').Close() }
        catch { throw "No se puede reemplazar $file. Si está abierto, cerralo y volvé a intentar. No se cambió nada." }
    }
    if ($old) { Remove-Item $old }

    Write-Host 'Las páginas y el servidor'
    $parts = @(foreach ($app in 'client', 'technician') {
        $folder = Join-Path $Root "apps\$app"
        $install = if (Test-Path (Join-Path $folder 'node_modules')) { '' } else { 'npm ci && ' }
        New-Part "paginas-$app" 300 "${install}npm run check && npm run build" -Folder $folder
    })
    # Rust brings its own linker, and this server needs no compiler of C.
    $parts += New-Part 'servidor-linux' 900 "cargo build --release --locked -p nx-server --target $linux" -Variables @{
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = 'rust-lld'
    }
    Test-Parts $parts

    # After the pages, which go inside them. The feature is what the command line
    # of Tauri asks for in a release.
    Write-Host 'Las aplicaciones'
    Test-Parts (New-Part 'aplicaciones' 1500 'cargo build --release --locked -p nx-client -p nx-technician --features tauri/custom-protocol' -Variables @{
        NX_SERVER = $Server
    })

    # Before copying any.
    foreach ($name in @($programs.Keys) -like '*.exe') {
        $bytes = [IO.File]::ReadAllBytes((Join-Path $Root $programs[$name]))
        if (-not [Text.Encoding]::GetEncoding(28591).GetString($bytes).Contains($Server)) {
            throw "$name no tiene adentro la dirección del servidor. En dist\ no quedó ningún programa."
        }
    }
    $sums = foreach ($name in $programs.Keys) {
        $to = Join-Path $dist $name
        Copy-Item (Join-Path $Root $programs[$name]) $to
        '{0}  {1}' -f (Get-FileHash $to -Algorithm SHA256).Hash.ToLower(), $name
    }
    # As `sha256sum -c` reads it on Linux.
    [IO.File]::WriteAllText((Join-Path $dist 'SHA256SUMS.txt'), ($sums -join "`n") + "`n")

    $version = git -C $Root rev-parse --short HEAD
    if (git -C $Root status --porcelain) { $version += ' con cambios sin guardar' }
    Write-Host "`nListo, para $Server ($version):" -ForegroundColor Green
    foreach ($name in $programs.Keys) {
        '  {0,-18} {1,5:0.0} MB' -f $name, ((Get-Item (Join-Path $dist $name)).Length / 1MB) | Write-Host
    }
    Write-Host "  en $dist"
    Write-Host 'Las aplicaciones no están firmadas: Windows avisa al abrirlas en otra PC.'
} catch {
    Write-Host "`n$_" -ForegroundColor Red
    exit 1
} finally {
    Stop-AllParts
}
