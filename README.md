# NX Assistance

Asistencia remota para Windows, de NX Computer. El cliente abre un programa que no se instala y dicta un código; el técnico lo escribe, el cliente acepta, y el técnico ve y maneja esa PC. La imagen y las teclas van cifradas de una PC a la otra: ni el servidor ni el relé pueden verlas.

> **No es para usar con clientes todavía.** La parte que comprueba que nadie se meta entre las dos PC (`crates/trust`) usa una biblioteca sin auditoría independiente y espera una revisión externa. Los programas lo dicen en pantalla.

## Hasta dónde llega esta etapa

Es la primera de cinco: ver la pantalla y controlar el mouse y el teclado con un código. Además de la revisión:

- Solo se probó en una PC, con una red simulada. La [primera prueba entre dos PC](docs/pendientes-manuales.md) está por hacerse, y las guías del servidor, en un [VPS](deploy/README.md) o en un [homelab](deploy/homelab/README.md), tampoco se probaron en uno real.
- Con ventanas abiertas como administrador, el técnico las ve pero no puede usarlas. Mientras Windows pide permiso, o con la PC bloqueada, tampoco ve.
- Muestra solo el monitor principal. No hay archivos, portapapeles, chat ni acceso sin alguien en la PC.
- Los programas no están firmados, así que Windows avisa al abrirlos, y no se actualizan solos. Las dos aplicaciones tienen que ser de la misma versión.
- En las ediciones "N" de Windows la aplicación del cliente no debería abrir: les falta `mfplat.dll`, que viene en el "Media Feature Pack" de Microsoft. No se probó.

## Qué hay en cada carpeta

| Carpeta | Qué es |
|---|---|
| `apps/client`, `apps/technician` | Las dos aplicaciones (Tauri 2, TypeScript) |
| `crates/server` | El servidor que presenta a las dos PC |
| `crates/agent`, `media`, `input`, `transport`, `signal`, `trust`, `protocol`, `shell` | Las partes de las aplicaciones |
| `deploy` | Cómo poner en marcha el servidor y el relé, en un [VPS](deploy/README.md) o en un [homelab](deploy/homelab/README.md) con el relé de Cloudflare |
| `scripts` | Probar en una PC, comprobar todo y hacer los programas |
| `tools/latency-probe` | Con lo que se midió el retraso |
| `docs` | [Pruebas a mano](docs/pendientes-manuales.md), [textos](docs/textos.md), [mediciones](docs/mediciones/etapa-1.md), [decisiones](docs/decisiones-etapa-1.md), [diseño y plan](docs/superpowers) |

## Preparar la PC

Windows 10 u 11 de 64 bits, con:

- [Visual Studio Build Tools](https://visualstudio.microsoft.com/es/visual-cpp-build-tools/), con "Desarrollo para el escritorio con C++".
- [Rust](https://rustup.rs). La versión exacta se descarga sola la primera vez.
- [Node.js](https://nodejs.org) 24.
- Para comprobar las licencias: `cargo install cargo-deny --locked`

## Probar todo en una sola PC

En PowerShell, desde esta carpeta:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\probar.ps1
```

Hace los programas, abre las dos aplicaciones con un servidor propio y dice cómo seguir. No necesita internet ni otra PC.

Para desarrollar, lo mismo a mano. La primera vez, las páginas:

```powershell
foreach ($app in 'client', 'technician') { Push-Location apps\$app; npm ci; npm run build; Pop-Location }
```

Y una cuenta de técnico:

```powershell
cargo run -p nx-server -- crear-cuenta "Tu nombre"
```

Guardá el token que muestra. Creá un archivo `config.toml` con esta línea y, debajo, las tres que te dio:

```toml
listen = "127.0.0.1:18411"
```

Después, cada cosa en su ventana de PowerShell:

```powershell
cargo run -p nx-server -- config.toml
```

```powershell
$env:NX_SERVER = 'ws://127.0.0.1:18411/ws'; cargo run -p nx-client
```

```powershell
$env:NX_KEY_FOLDER = "$env:TEMP\nx-prueba"; $env:NX_SERVER = 'ws://127.0.0.1:18411/ws'; cargo run -p nx-technician
```

La segunda guarda la clave de prueba en una carpeta aparte, para no pisar la tuya. Pegá ahí el token.

Al aceptar, destildá "Controlar mouse y teclado": en una sola PC estarías manejando tu propio mouse. Vas a ver la pantalla repetida adentro de sí misma; es lo esperado.

## Comprobar

```powershell
powershell -ExecutionPolicy Bypass -File scripts\check.ps1
```

Pruebas, formato, avisos del compilador, licencias, y que la red simulada de las pruebas no entre en ningún programa. No toca la pantalla ni el mouse. Con `-Hardware` agrega las que sí: pregunta antes, y hay que dejar la PC quieta unos minutos.

## Hacer los programas

```powershell
powershell -ExecutionPolicy Bypass -File scripts\release.ps1 -Server wss://nx.midominio.com/ws
```

Deja en `dist` las dos aplicaciones, con esa dirección adentro, y el servidor para Linux. Las dos se copian y se abren, sin instalar nada. Al cerrarlas no dejan nada en la PC, salvo la clave del técnico en la suya.

## Licencia

El código se publica solo para consulta. Todos los derechos son de NX Computer: ver [LICENSE](LICENSE).

Las aplicaciones incluyen bibliotecas de otros autores, cada una con su licencia: ver [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt), o el botón "Licencias" de cada una. Cuando cambia una biblioteca se hace de nuevo con `node scripts/licencias.mjs`.
