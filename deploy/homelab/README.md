# Poner en marcha el servidor en un homelab

> **Esta guía todavía no se probó en un equipo real, ni el relé contra Cloudflare.** Cada opción se revisó contra su documentación, y el pedido de credenciales, contra una imitación de Cloudflare. Si algo no sale como dice acá, anotá el paso y lo que apareció.
>
> **No es para usar con clientes todavía.** Falta la [revisión de seguridad externa](../README.md#pendiente-revisión-de-seguridad-externa).

Es otra forma de hacer lo mismo que la [guía del VPS](../README.md), para un equipo propio que ya tenés prendido en tu casa o en el local:

- **El servidor de NX** anda en ese equipo, en Docker.
- **Un túnel de Cloudflare** lo publica con un nombre de tu dominio. No hay que abrir puertos en el router, ni tener IP fija, ni ocuparse del certificado.
- **El relé es el de Cloudflare.** Une a dos PC que no pueden conectarse directamente. Un túnel no sirve para eso, y ponerlo en tu conexión haría pasar por ella el video de todas las sesiones.

| | VPS | Homelab |
|---|---|---|
| Costo | El del servidor, fijo | El relé: los primeros 1.000 GB de cada mes son gratis y después cuesta US$ 0,05 por GB ([precios](https://developers.cloudflare.com/realtime/turn/faq/), vistos el 29/12/2026) |
| Si se corta tu internet o la luz | Sigue andando | Nadie puede empezar una sesión. Las que ya están conectadas siguen, pero no vuelven solas si se cortan |
| Quién ve lo que ve el servidor | Vos y el proveedor del VPS | Vos y Cloudflare |

Lo último importa. El túnel descifra en Cloudflare lo que va al servidor: los primeros 4 números del código, el nombre del técnico **y su clave**. Con esa clave alguien podría ocupar el lugar del técnico y gastar los intentos de un código, pero no entrar ni pedirle permiso al cliente: para eso hacen falta los otros 8 números, que no salen de las dos PC. La pantalla y las teclas van cifradas de una a la otra, también cuando pasan por el relé.

## 1. Lo que necesitás antes de empezar

- **Un equipo con Linux de 64 bits (x86-64)**, con Docker y `docker compose`. Hacer el programa ahí pide bastante más que usarlo: calculá 2 GB de memoria y 4 GB de disco libres.
- **Un dominio en Cloudflare**, con sus servidores de nombres.
- **Los programas para las dos PC**, hechos con el nombre que le vas a dar. En tu PC:

  ```powershell
  powershell -ExecutionPolicy Bypass -File scripts\release.ps1 -Server wss://nx.midominio.com/ws
  ```

En toda la guía, cambiá `midominio.com` por tu dominio. Usá un nombre de un solo nivel, como `nx.midominio.com`: el certificado gratis de Cloudflare no cubre `algo.nx.midominio.com`.

## 2. La clave del relé, en Cloudflare

En el [panel de Cloudflare](https://dash.cloudflare.com), en **Realtime > TURN Server**, creá una clave. Muestra dos datos: el identificador y el secreto. El secreto aparece una sola vez: guardalo en tu administrador de contraseñas. Quien lo tenga puede usar el relé a tu cuenta.

## 3. El túnel, en Cloudflare

En **Networking > Tunnels** creá un túnel, con **Create Tunnel**. Te muestra un comando para instalarlo: de ahí solo sirve el texto largo que empieza con `eyJ`, que es el token. No ejecutes el comando.

Después, en **Routes > Add route > Published application**:

| Campo | Valor |
|---|---|
| Hostname | `nx.midominio.com` |
| Service URL | `http://localhost:8080` |

No le pongas Cloudflare Access delante: las aplicaciones no pueden iniciar sesión ahí.

**¿Ya tenés un túnel en ese equipo?** Si ve el `127.0.0.1` del equipo (en Docker, con `network_mode: host`), alcanza con agregarle ese nombre. Salteá lo del token y, en el paso 5, levantá solo el servidor con `docker compose up -d --build nx-server`.

## 4. Los archivos, en el equipo

```bash
git clone https://github.com/skyguard-studio/nx-assistance
cd nx-assistance/deploy/homelab
umask 077
cp config.example.toml config.toml
```

Hacé el programa. La primera vez tarda varios minutos:

```bash
docker compose build nx-server
```

Creá tu cuenta de técnico. El nombre es el que va a ver el cliente cuando le pidas permiso:

```bash
docker run --rm nx-server-homelab crear-cuenta "Tu nombre"
```

Aparecen dos cosas:

- **El token**: es la clave que vas a pegar en la aplicación del técnico. No se puede volver a mostrar, así que guardala ahora en tu administrador de contraseñas.
- **Tres líneas para la configuración**, que empiezan con `[[accounts]]`.

Abrí el archivo con `nano config.toml`. Reemplazá las tres líneas de `[[accounts]]` por las tuyas, y en `[cloudflare]` poné el identificador y el secreto del paso 2. Guardá con Ctrl+O y Enter, y salí con Ctrl+X.

Hacé lo mismo con el token del túnel: `nano tunel.token`, pegalo solo, en una línea, y guardá.

Los dos archivos tienen secretos. Git los ignora, y con esto los leen solo los dos programas, que usan el usuario 65532. Desde acá, para cambiarlos hace falta `sudo`:

```bash
sudo chown 65532:65532 config.toml tunel.token
sudo chmod 400 config.toml tunel.token
```

## 5. Arrancar

```bash
docker compose up -d
docker compose ps
```

Los dos tienen que decir `Up`. Mirá también sus registros, con `docker compose logs`: el del túnel tiene que decir `Registered tunnel connection`.

## 6. Comprobar, desde tu PC

- **Responde.** Abrí `https://nx.midominio.com/health`: tiene que decir `ok`, con el candado y sin avisos.
- **Sabe quién es cada uno.** Abrí `https://nx.midominio.com/mi-ip`: tiene que mostrar la IP pública de tu conexión. Si muestra `127.0.0.1`, los límites contarían a todos los clientes como uno solo.
- **Las aplicaciones entran.** Abrí `dist\nx-client.exe`: en unos segundos tiene que mostrar un código de 12 números.
- **El relé.** Lo dice la [primera prueba entre dos PC](../../docs/pendientes-manuales.md), cuando están en redes distintas: la barra del técnico muestra si la conexión pasa por él.

## Si algo no funciona

| Qué pasa | Dónde mirar |
|---|---|
| `nx-server` se reinicia todo el tiempo | `docker compose logs nx-server` dice qué falta en `config.toml`. Si dice que no lo puede leer, repetí el `chown` del paso 4. |
| `/health` da error 502 | El túnel anda y no encuentra el servidor: tiene que apuntar a `http://localhost:8080`. |
| Otro programa ya usa el puerto 8080 | Cambialo en `listen`, en `config.toml`, y en el **Service URL** del túnel. |
| `/health` responde y las aplicaciones no se conectan | En la configuración de seguridad de tu dominio, en Cloudflare, apagá **Bot Fight Mode**. Puede frenar programas que no son navegadores y no admite excepciones; se apaga para todo el dominio. Fijate también que en **Network** estén prendidos los WebSockets. |
| Funciona en la misma red y no entre dos distintas | El relé. `docker compose logs nx-server` cuenta cada minuto lo que falló: ver abajo. |

Sin el relé la sesión empieza igual, y solo funciona si las dos PC pueden conectarse directamente. En el registro aparece por qué no hubo:

| Dice | Significa |
|---|---|
| `cloudflare refuses the key` | El identificador o el secreto están mal, o la clave se borró |
| `cloudflare does not answer` | El equipo no llega a `rtc.live.cloudflare.com`, tardó más de 3 segundos, o tiene mal la hora y no puede comprobar el certificado |
| `cloudflare answers something else` | Cloudflare tiene un problema, o cambió la forma de pedirlas |

## Mantenimiento

- **Actualizar el servidor de NX**, desde esta carpeta. Las dos aplicaciones tienen que ser de la misma versión:

  ```bash
  git pull && docker compose up -d --build
  ```

- **Actualizar el túnel**, cada pocos meses: poné en `compose.yaml` la [última versión](https://github.com/cloudflare/cloudflared/releases) y ejecutá `docker compose up -d`. Cloudflare atiende las de menos de un año.
- **Agregar o quitar un técnico:** editá las cuentas con `sudo nano config.toml` y ejecutá `docker compose restart nx-server`.
- **Si la clave del relé o el token del túnel se filtran:** borralos en Cloudflare, creá otros, cambialos en su archivo y ejecutá `docker compose restart`.
- **El gasto del relé** se ve en el panel de Cloudflare, en Realtime. Una sesión que pasa por él usa hasta unos 9 GB por hora; con la pantalla quieta, mucho menos.
