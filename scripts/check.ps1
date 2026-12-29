<#
.SYNOPSIS
Comprueba todo lo que se puede comprobar sin una segunda PC.

.DESCRIPTION
Sin opciones no toca ni la pantalla ni el mouse, y se puede seguir trabajando.
Tarda unos dos minutos, más lo que haya que compilar.
Lo que dice cada parte queda en target\scripts.

.PARAMETER Hardware
Agrega las pruebas que usan la pantalla, el mouse, el teclado y la placa de video
de verdad. Hay que dejar la PC quieta mientras duran, así que antes pregunta.

.EXAMPLE
powershell -ExecutionPolicy Bypass -File scripts\check.ps1
#>
param([switch] $Hardware)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'parts.ps1')

$products = 'nx-client', 'nx-technician', 'nx-server'
$simulated = '--features nx-transport/test-net'
$failed = @()
$clock = [System.Diagnostics.Stopwatch]::StartNew()

# The simulated network accepts what no real one should.
function Test-Product([string] $Product, $Part) {
    if ($Part.Failure) { return }
    $tree = Get-Content $Part.Log -Encoding UTF8
    if (-not ($tree -match "^$Product v")) {
        $Part.Failure = 'no se entiende lo que respondió Cargo'
    } elseif ($found = $tree -match '\[[^\]]*test-net') {
        $Part.Failure = "la red simulada de las pruebas entra en ${Product}: $($found[0])"
    }
    if ($Part.Failure) {
        Write-Host "  FALLA  $($Part.Name): $($Part.Failure)" -ForegroundColor Red
        $Part
    }
}

# What Cargo has built to run, from what it says of each thing.
function Get-TestPrograms($Part) {
    foreach ($line in Get-Content $Part.Log -Encoding UTF8) {
        if (-not $line.StartsWith('{"reason":"compiler-artifact"')) { continue }
        $built = $line | ConvertFrom-Json
        if ($built.executable -and $built.profile.test) {
            $folder = Split-Path $built.manifest_path
            $name = Split-Path ($folder -replace '\\src-tauri$') -Leaf
            $name += if ($built.target.kind -contains 'test') { "-$($built.target.name)" } else { ".$($built.target.kind[0])" }
            [pscustomobject]@{ Name = "pruebas-rust-$name"; File = $built.executable; Folder = $folder }
        }
    }
}

try {
    Write-Host 'Las páginas, el formato, las licencias y qué entra en cada programa'
    $parts = @(foreach ($app in 'client', 'technician') {
        $folder = Join-Path $Root "apps\$app"
        $line = 'npm run check && npm test'
        # The apps do not compile without their pages.
        if (-not (Test-Path (Join-Path $folder 'dist\index.html'))) { $line = "npm run build && $line" }
        if (-not (Test-Path (Join-Path $folder 'node_modules'))) { $line = "npm ci && $line" }
        New-Part "pruebas-$app" 300 $line -Folder $folder
    })
    $parts += New-Part 'formato' 60 'cargo fmt --all --check'
    $parts += New-Part 'licencias' 120 'cargo deny check licenses'
    $parts += New-Part 'licencias-servidor' 120 ('cargo deny --manifest-path crates/server/Cargo.toml ' +
        '--features cloudflare --config crates/server/deny.toml check licenses')
    # With the features of each package: `-e features` does not tell those that
    # come from the command line.
    $trees = @(foreach ($product in $products) {
        New-Part "contenido-$product" 60 "cargo tree --locked -e no-dev -p $product -f ""{p} [{f}]"""
    })
    $failed += Invoke-Parts ($parts + $trees)
    for ($i = 0; $i -lt $products.Count; $i++) { $failed += Test-Product $products[$i] $trees[$i] }

    # Cargo builds one thing at a time in the same folder. Clippy does not use
    # what the tests need, so it comes after them, while they run.
    Write-Host 'Compilar las pruebas'
    $build = New-Part 'compilar' 900 ("cargo test --locked --workspace $simulated --no-run " +
        '--message-format json-render-diagnostics')
    $broken = Invoke-Parts $build
    $failed += $broken
    Write-Host 'Las pruebas de Rust y Clippy'
    # Then the products as they ship: what exists only with the simulated network
    # is not there. And the server with the relay of Cloudflare, which is off in
    # both. In the same part, as Cargo would not do them at once.
    $parts = @(New-Part 'clippy' 900 ("cargo clippy --locked --workspace --all-targets $simulated -- -D warnings && " +
        "cargo clippy --locked $($products.ForEach({ "-p $_" })) -- -D warnings && " +
        'cargo clippy --locked -p nx-server --all-targets --features cloudflare -- -D warnings'))
    if (-not $broken) {
        # Cargo would run these files one after another, which takes four minutes,
        # most of them waiting. More than three at once is too much for those that
        # measure times.
        $programs = @(Get-TestPrograms $build)
        if ($programs.Count -lt 10) { throw "Cargo dio solo $($programs.Count) archivos de pruebas." }
        # The longest first.
        $parts = @($programs | Sort-Object { $_.Name -notlike '*-transport-*' } | ForEach-Object {
            New-Part $_.Name 300 """$($_.File)""" -Folder $_.Folder
        }) + $parts
        # Here because it reads the libraries, which by now have been downloaded.
        $parts += New-Part 'avisos-de-terceros' 120 'node scripts/licencias.mjs --comprobar'
        $parts += New-Part 'pruebas-doc' 300 "cargo test --locked --workspace $simulated --doc"
        $parts += New-Part 'pruebas-servidor-cloudflare' 900 'cargo test --locked -p nx-server --features cloudflare'
    }
    $failed += Invoke-Parts $parts -AtOnce 3

    if ($Hardware -and -not $failed) {
        $tests = "cargo test --locked --release --workspace $simulated --no-fail-fast"
        Write-Host 'Compilar las pruebas de hardware'
        $build = Invoke-Parts (New-Part 'compilar-hardware' 1500 "$tests --no-run")
        $failed += $build
        if (-not $build) {
            Write-Host "`nLas pruebas de hardware mueven el mouse, escriben y miran la pantalla." -ForegroundColor Yellow
            Write-Host 'Guardá lo que tengas abierto y no toques la PC hasta que terminen: unos minutos.'
            if ((Read-Host 'Escribí SI para empezar') -eq 'si') {
                $failed += Invoke-Parts (New-Part 'pruebas-hardware' 900 "$tests -- --ignored --test-threads=1")
            } else {
                $Hardware = $false
            }
        }
    } elseif ($Hardware) {
        Write-Host 'Las de hardware quedan para cuando lo demás esté bien.'
    }
} catch {
    Write-Host "`n$_" -ForegroundColor Red
    exit 1
} finally {
    Stop-AllParts
}

$took = '{0:0} s' -f $clock.Elapsed.TotalSeconds
if ($failed) {
    Write-Host "`nFalla ($took): $(($failed | ForEach-Object Name) -join ', ')" -ForegroundColor Red
    exit 1
}
Write-Host "`nTodo bien ($took)." -ForegroundColor Green
if (-not $Hardware) { Write-Host 'Sin las pruebas de hardware, que se piden con -Hardware.' }
