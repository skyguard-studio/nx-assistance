<#
.SYNOPSIS
Abre las dos aplicaciones en esta PC, con un servidor propio, para probarlas.

.DESCRIPTION
No hace falta internet, ni otra PC, ni instalar nada. La primera vez hace los
programas, que tarda unos minutos; después abre enseguida.
Todo queda en dist\prueba. Esos programas solo sirven en esta PC: para usarlos
entre dos están los de release.ps1.

.EXAMPLE
powershell -ExecutionPolicy Bypass -File scripts\probar.ps1
#>
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'parts.ps1')

$address = '127.0.0.1:18411'
$folder = Join-Path $Root 'dist\prueba'
$config = Join-Path $folder 'config.toml'
$keyFile = Join-Path $folder 'clave.txt'
$log = Join-Path $Logs 'servidor-de-prueba.log'
$stamp = Join-Path $folder 'hecho.txt'
$programs = 'nx-server.exe', 'nx-client.exe', 'nx-technician.exe'
$server = $null

function Build-Parts([object[]] $Parts) {
    if (Invoke-Parts $Parts) { throw 'No se pudieron hacer los programas.' }
}

try {
    $null = New-Item -ItemType Directory -Force $folder
    $open = Get-Process | Where-Object { $_.Path -and (Split-Path $_.Path) -eq $folder }
    if ($open) { throw "Todavía están abiertos los de otra vez ($(($open.ProcessName | Sort-Object -Unique) -join ', ')). Cerralos y volvé a intentar." }

    # Making the pages again, even the same ones, would make Cargo start over.
    $missing = @($programs + 'hecho.txt') | Where-Object { -not (Test-Path (Join-Path $folder $_)) }
    $changed = if (-not $missing) {
        $made = (Get-Item $stamp).LastWriteTime
        git -C $Root ls-files -- apps crates Cargo.toml Cargo.lock THIRD-PARTY-NOTICES.txt |
            Where-Object { (Get-Item (Join-Path $Root $_)).LastWriteTime -gt $made }
    }
    if ($missing -or $changed) {
        Write-Host 'Haciendo los programas: la primera vez tarda unos minutos'
        $began = Get-Date
        Build-Parts @(foreach ($app in 'client', 'technician') {
            $pages = Join-Path $Root "apps\$app"
            $install = if (Test-Path (Join-Path $pages 'node_modules')) { '' } else { 'npm ci && ' }
            New-Part "paginas-$app" 300 "${install}npm run build" -Folder $pages
        })
        # As they ship, except for the address.
        Build-Parts (New-Part 'programas-de-prueba' 1500 ('cargo build --release --locked -p nx-server -p nx-client ' +
            '-p nx-technician --features tauri/custom-protocol') -Variables @{ NX_SERVER = "ws://$address/ws" })
        foreach ($name in $programs) { Copy-Item (Join-Path $Root "target\release\$name") $folder }
        [IO.File]::WriteAllText($stamp, 'De esta hora son los programas.')
        (Get-Item $stamp).LastWriteTime = $began
    }

    if (-not ((Test-Path $config) -and (Test-Path $keyFile))) {
        $said = & (Join-Path $folder 'nx-server.exe') crear-cuenta 'Prueba'
        $key = $said | Where-Object { $_ -match '^\S{20,}$' } | Select-Object -First 1
        $account = @($said | Where-Object { $_ -match '^(\[\[accounts\]\]|name = |token_hash = )' })
        if (-not $key -or $account.Count -ne 3) { throw 'No se entiende lo que respondió el servidor al crear la cuenta.' }
        # Without the mark that PowerShell 5.1 puts at the start.
        [IO.File]::WriteAllText($config, (@("listen = ""$address""") + $account -join "`n") + "`n")
        [IO.File]::WriteAllText($keyFile, $key)
    }

    $start = @{ FilePath = Join-Path $folder 'nx-server.exe'; ArgumentList = """$config"""; WindowStyle = 'Hidden'; PassThru = $true }
    $server = Start-Process @start -RedirectStandardOutput $log -RedirectStandardError "$log.err"
    if ($server.WaitForExit(1500)) { throw "El servidor no arrancó: $(Get-Content "$log.err" -Encoding UTF8 -Raw)" }
    foreach ($name in 'nx-client.exe', 'nx-technician.exe') { Start-Process (Join-Path $folder $name) }

    Write-Host "`nListo. Se abrieron las dos ventanas." -ForegroundColor Green
    Write-Host @"

  1. En la del técnico pegá esta clave (solo la primera vez):

       $([IO.File]::ReadAllText($keyFile))

  2. Escribí ahí el código de 12 números que muestra la del cliente.
  3. En la del cliente, destildá "Controlar mouse y teclado" y aceptá. En una
     sola PC estarías manejando tu propio mouse.

Vas a ver tu pantalla repetida adentro de sí misma: es lo esperado.
"@
    $null = Read-Host "`nCuando termines, cerrá las dos ventanas y apretá Enter acá"
} catch {
    Write-Host "`n$_" -ForegroundColor Red
    exit 1
} finally {
    if ($server -and -not $server.HasExited) { $server.Kill() }
    Stop-AllParts
}
