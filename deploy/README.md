# Poner en marcha el servidor

> **Esta guía todavía no se probó en un servidor real.** Los programas y cada opción se revisaron contra su documentación, pero no se ejecutaron juntos. Lo que más hay que mirar la primera vez: que nginx reparta bien el puerto 443 (paso 8), que el relé funcione desde afuera (paso 9) y que renovar el certificado no corte nada. Si algo no sale como dice acá, anotá el paso y lo que apareció.
>
> **No es para usar con clientes todavía.** Falta la [revisión de seguridad externa](#pendiente-revisión-de-seguridad-externa).

En un solo servidor quedan dos cosas:

- **El servidor de NX** (`nx-server`): presenta a las dos PC cuando el técnico escribe el código. No ve la pantalla, ni las teclas, ni los 8 números secretos del código.
- **El relé** ([coturn](https://github.com/coturn/coturn), un programa libre): une a dos PC que no pueden conectarse directamente. Solo ve datos cifrados.

Los dos necesitan el puerto 443, el de las páginas web seguras, porque casi ninguna red lo bloquea. Lo comparten: nginx mira qué nombre pide cada conexión y se la pasa a uno o al otro.

Se tarda alrededor de una hora. Si preferís usar un equipo tuyo, sin abrir puertos en el router, está la [guía del homelab](homelab/README.md).

## 1. Lo que necesitás antes de empezar

- **Un servidor (VPS) con Ubuntu 24.04 recién instalado**, de 64 bits (x86-64), con una IPv4 pública y cerca de los clientes. Alcanza con 1 GB de memoria. Fijate cuánto tráfico incluye el plan: el video de las sesiones que usan el relé entra y sale por ahí, hasta unos 9 GB por hora en cada sentido.
- **Un dominio**, y en él dos nombres que apunten a la IP del servidor. En la página donde administrás el dominio, creá dos registros de tipo **A**:

  | Nombre | Para qué |
  |---|---|
  | `nx.midominio.com` | El servidor de NX |
  | `relay.midominio.com` | El relé |

  No crees registros de tipo AAAA. Si el dominio está en Cloudflare, dejá los dos en "Solo DNS" (la nube gris): el relé no funciona a través de Cloudflare.
- **Los programas**, hechos en tu PC con el nombre de tu servidor. Quedan en la carpeta `dist`:

  ```powershell
  powershell -ExecutionPolicy Bypass -File scripts\release.ps1 -Server wss://nx.midominio.com/ws
  ```

En toda la guía, cambiá `midominio.com` por tu dominio.

## 2. Copiar los archivos al servidor

En tu PC, en la carpeta del proyecto. Cambiá `usuario` por el que te dio el proveedor (muchas veces es `root` o `ubuntu`):

```powershell
scp -r deploy dist\nx-server dist\SHA256SUMS.txt usuario@nx.midominio.com:
```

La primera vez pregunta si confiás en ese servidor: escribí `yes`. Después entrá. **Todos los comandos que siguen, hasta el paso 8, se escriben ahí:**

```powershell
ssh usuario@nx.midominio.com
```

Comprobá que el programa llegó entero. Tiene que decir `nx-server: OK`:

```bash
sha256sum --check --ignore-missing SHA256SUMS.txt
```

## 3. Anotar tus datos

Los comandos que siguen usan estos datos, así no tenés que cambiarlos en cada uno. Cambiá los dos nombres y la IP pública, y pegalo:

```bash
cat > ~/nx.env <<'FIN'
SITIO=nx.midominio.com
RELE=relay.midominio.com
IP_PUBLICA=203.0.113.10
IP_LOCAL=$(ip route get 1.1.1.1 | sed -n 's/.* src \([0-9.]*\).*/\1/p')
FIN
source ~/nx.env
echo "$SITIO $RELE $IP_PUBLICA $IP_LOCAL"
```

Tienen que aparecer los dos nombres y las dos IP. Las dos IP suelen ser iguales; en algunos proveedores (Amazon, Google, Azure) son distintas y también está bien.

**Si cerrás la conexión y volvés a entrar, ejecutá otra vez `source ~/nx.env`** antes de seguir.

## 4. Instalar y abrir los puertos

```bash
sudo apt update && sudo apt upgrade -y
sudo apt install -y nginx libnginx-mod-stream coturn certbot
sudo systemctl stop coturn
```

Ahora el cortafuegos. El puerto 22 va primero: es por donde estás conectado, y sin él perdés el acceso. Al final pregunta si seguir: escribí `y`.

```bash
sudo ufw allow 22/tcp
sudo ufw allow 80/tcp
sudo ufw allow 443/tcp
sudo ufw allow 3478/udp
sudo ufw allow 49152:50175/udp
sudo ufw enable
```

| Puerto | Para qué |
|---|---|
| 22 TCP | Administrar el servidor |
| 80 TCP | Obtener y renovar el certificado |
| 443 TCP | El servidor de NX, y el relé cuando la red no deja usar UDP |
| 3478 UDP | El relé |
| 49152 a 50175 UDP | Los datos de las sesiones que pasan por el relé |

Muchos proveedores tienen además su propio cortafuegos en la página web ("Security group", "Firewall"). Abrí ahí los mismos puertos.

## 5. El certificado

Uno solo, para los dos nombres. Te va a pedir un correo y que aceptes las condiciones de Let's Encrypt:

```bash
sudo certbot certonly --webroot -w /var/www/html --cert-name nx-assistance -d "$SITIO" -d "$RELE"
```

Tiene que decir `Successfully received certificate`. Si no, casi siempre es que uno de los nombres todavía no apunta al servidor o que el puerto 80 está cerrado.

Se renueva solo, cada dos meses más o menos. Este archivo hace que coturn y nginx usen el nuevo:

```bash
sudo install -m 755 ~/deploy/certbot/nx-assistance.sh /etc/letsencrypt/renewal-hooks/deploy/
sudo /etc/letsencrypt/renewal-hooks/deploy/nx-assistance.sh
```

## 6. El relé y el servidor de NX

Cada uno tiene su archivo de configuración, que solo él puede leer:

```bash
sudo useradd --system --no-create-home --shell /usr/sbin/nologin nx-server
sudo install -o root -g turnserver -m 640 ~/deploy/coturn/turnserver.conf /etc/turnserver.conf
sudo install -d -o root -g nx-server -m 750 /etc/nx-assistance
sudo install -o root -g nx-server -m 640 ~/deploy/server/config.example.toml /etc/nx-assistance/config.toml
sudo sed -i "s/CAMBIAR_IP_DEL_SERVIDOR/$IP_LOCAL/; s/CAMBIAR_DOMINIO/$RELE/" /etc/turnserver.conf
sudo sed -i "s/CAMBIAR_DOMINIO/$RELE/" /etc/nx-assistance/config.toml
```

**Solo si en el paso 3 las dos IP eran distintas:**

```bash
sudo sed -i "s|^#external-ip=.*|external-ip=$IP_PUBLICA/$IP_LOCAL|; s|^#allowed-peer-ip=.*|allowed-peer-ip=$IP_LOCAL|" /etc/turnserver.conf
```

Ahora el secreto que comparten. Es la llave del relé: se crea acá, no se muestra y no sale del servidor. Pegá la línea tal cual, con las comillas simples: así tampoco queda en los registros.

```bash
sudo sh -c 's=$(openssl rand -hex 32) && printf "s/CAMBIAR_SECRETO/%s/\n" "$s" | sed -i -f /dev/stdin /etc/turnserver.conf /etc/nx-assistance/config.toml'
```

### La cuenta del técnico

```bash
sudo install -m 755 ~/nx-server /usr/local/bin/nx-server
nx-server crear-cuenta "Tu nombre"
```

El nombre es el que va a ver el cliente cuando le pidas permiso. Aparecen dos cosas:

- **El token**: es la clave que vas a pegar en la aplicación del técnico. No se puede volver a mostrar, así que guardala ahora en tu administrador de contraseñas. No la mandes por chat ni por correo.
- **Tres líneas para la configuración**, que empiezan con `[[accounts]]`. Copialas y abrí el archivo:

  ```bash
  sudo nano /etc/nx-assistance/config.toml
  ```

  Reemplazá con ellas las tres líneas que ya están ahí (`[[accounts]]`, `name` y `token_hash`). Guardá con Ctrl+O y Enter, y salí con Ctrl+X.

### Arrancar los dos

```bash
sudo install -m 644 ~/deploy/server/nx-server.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now nx-server
sudo systemctl enable coturn
sudo systemctl restart coturn
systemctl is-active nx-server coturn
```

Tiene que decir `active` dos veces. Comprobá también que no quedó nada sin completar; este comando no tiene que mostrar nada:

```bash
sudo grep -n "^[^#]*CAMBIAR" /etc/turnserver.conf /etc/nx-assistance/config.toml
```

## 7. La puerta de entrada

```bash
sudo install -m 644 ~/deploy/nginx/entrada.conf /etc/nginx/modules-enabled/90-nx-assistance.conf
sudo install -m 644 ~/deploy/nginx/sitio.conf /etc/nginx/conf.d/nx-assistance.conf
sudo sed -i "s/CAMBIAR_DOMINIO/$RELE/; s/CAMBIAR_IP_DEL_SERVIDOR/$IP_LOCAL/" /etc/nginx/modules-enabled/90-nx-assistance.conf
sudo sed -i "s/CAMBIAR_SITIO/$SITIO/" /etc/nginx/conf.d/nx-assistance.conf
sudo nginx -t
```

La última línea tiene que decir `test is successful`. Solo entonces:

```bash
sudo systemctl restart nginx
```

## 8. Comprobar, en el servidor

**Cada uno escucha donde debe.** Tienen que aparecer `nginx` en el 443, `turnserver` en el 3478 (udp) y en el 5349, y `nx-server` en `127.0.0.1:8080`:

```bash
sudo ss -lntup | grep -E "nginx|turnserver|nx-server"
```

**El certificado sirve para los dos nombres.** Debajo de cada uno tiene que decir `Verified peername`, con ese mismo nombre:

```bash
for nombre in "$SITIO" "$RELE"; do
  echo "== $nombre"
  timeout 10 openssl s_client -connect "$nombre:443" -servername "$nombre" -verify_hostname "$nombre" < /dev/null 2>&1 | grep -E "Verified peername|error"
done
```

- **No aparece nada, o dice `connect` o `Name or service not known`:** no se pudo conectar. Comprobá que los dos anden, con `systemctl is-active nginx coturn`, que el nombre apunte a la IP del servidor y que el puerto 443 esté abierto.
- **Dice `verify error`:** el certificado no es el de ese nombre. Repetí los pasos 5 y 7.
- **Dice `alert`:** nginx no conoce ese nombre. Repetí el paso 7.

**El relé tomó la lista de direcciones prohibidas.** Tiene que mostrar una línea `Black listing` por cada `denied-peer-ip`:

```bash
sudo journalctl -u coturn | grep "Black listing"
```

**El relé no deja llegar a redes privadas.** Este programa viene con coturn. Tiene que fallar con `403` (`Forbidden IP`), y no terminar con mensajes enviados y recibidos:

```bash
sudo sh -c "turnutils_uclient -v -c -n 1 -e 10.0.0.1 -W \"\$(sed -n s/^static-auth-secret=//p /etc/turnserver.conf)\" $IP_LOCAL"
```

**El certificado se va a poder renovar.** Tiene que decir que todas las renovaciones simuladas salieron bien:

```bash
sudo certbot renew --dry-run
```

## 9. Comprobar, desde tu PC

**El servidor de NX responde.** Abrí `https://nx.midominio.com/health` en el navegador: tiene que decir `ok`, con el candado y sin avisos.

**Sabe quién es cada uno.** Abrí `https://nx.midominio.com/mi-ip`: tiene que mostrar la IP pública de tu conexión (la misma que muestra cualquier página de "cuál es mi IP"). Si muestra `127.0.0.1`, los límites contarían a todos los clientes como uno solo.

**El relé funciona.** Creá en el servidor unas credenciales que duran una hora:

```bash
usuario="$(( $(date +%s) + 3600 )):prueba"
secreto="$(sudo sed -n 's/^static-auth-secret=//p' /etc/turnserver.conf)"
printf '%s' "$usuario" | openssl dgst -sha1 -hmac "$secreto" -binary | base64
echo "$usuario"
unset secreto
```

La primera línea es la contraseña y la segunda el usuario. En tu PC abrí <https://webrtc.github.io/samples/src/content/peerconnection/trickle-ice/>, sacá el servidor que viene cargado y probá con ellas estas dos direcciones, una por vez:

- `turn:relay.midominio.com:3478?transport=udp`
- `turns:relay.midominio.com:443?transport=tcp`

Marcá "relay" y apretá "Gather candidates". Con cada una tiene que aparecer una fila de tipo `relay` con la IP pública del servidor.

**Las aplicaciones.** Abrí `dist\nx-client.exe`: en unos segundos tiene que mostrar un código de 12 números. Lo que sigue es la [primera prueba entre dos PC](../docs/pendientes-manuales.md).

## Si algo no funciona

| Qué pasa | Dónde mirar |
|---|---|
| Un servicio no dice `active` | `sudo journalctl -u nx-server -n 30`, o con `coturn` o `nginx` en lugar de `nx-server`. Dice qué opción no entendió. |
| `nginx -t` dice `unknown directive "stream"` | Falta el módulo: `sudo apt install libnginx-mod-stream`. |
| La aplicación dice que no hay conexión con el servicio | Que `/health` responda `ok` desde esa misma PC. Si responde, la aplicación se hizo con otro nombre: volvé a hacerla con `release.ps1`. |
| `/health` da error 502 | nginx anda y `nx-server` no: mirá su registro. |
| El técnico ve que su clave no vale | Las líneas `[[accounts]]` no son las de ese token. Creá otra cuenta y reemplazalas. |
| Funciona en la misma red y no entre dos distintas | El relé: repetí la prueba del paso 9 y revisá los puertos UDP en el cortafuegos del proveedor. |

Los registros no guardan direcciones de los clientes, salvo cuando nginx no puede entregar una conexión: eso queda en `/var/log/nginx/error.log`. Ubuntu empieza un archivo nuevo cada día en que hubo algo y guarda los 14 anteriores, así que con pocos errores pueden pasar meses hasta que se borre.

## Mantenimiento

- **Una vez por mes:** `sudo apt update && sudo apt upgrade`. El servidor está expuesto a internet y estos programas han tenido fallas de seguridad.
- **Agregar un técnico:** `nx-server crear-cuenta "Nombre"`, agregá sus tres líneas debajo de las del anterior y ejecutá `sudo systemctl restart nx-server`. Para darlo de baja, borrá sus líneas y reiniciá igual.
- **Actualizar el servidor de NX:** hacé los programas de nuevo, copiá `nx-server` (paso 2) y ejecutá `sudo install -m 755 ~/nx-server /usr/local/bin/nx-server && sudo systemctl restart nx-server`. Las sesiones en curso siguen, pero no pueden volver solas si se cortan justo en ese momento.
- **Las dos aplicaciones tienen que ser de la misma versión.** Si cambiás una, cambiá la otra.
- **Si el secreto del relé se filtra**, creá otro. Corta las sesiones que pasan por el relé:

  ```bash
  sudo sh -c 's=$(openssl rand -hex 32) && printf "s/^static-auth-secret=.*/static-auth-secret=%s/\ns/^secret = .*/secret = \"%s\"/\n" "$s" "$s" | sed -i -f /dev/stdin /etc/turnserver.conf /etc/nx-assistance/config.toml'
  sudo systemctl restart coturn nx-server
  ```

## Qué ve el servidor y qué no

Se grabó todo lo que pasó por el servidor en una sesión completa, con un corte y su vuelta (28/12/2026, en una sola PC y con una imagen inventada). Después se buscó en la grabación, tal cual, en base64 y en hexadecimal.

| Lo ve | No apareció |
|---|---|
| Los primeros 4 números del código | Los otros 8, que son los secretos |
| El nombre del técnico y su clave, que es como demuestra quién es | Lo que se escribió |
| Las direcciones de red de las dos PC, y cuándo empieza y termina la sesión | Los textos de la imagen |

Quien administre el servidor puede saber entonces quién se conectó con quién y cuándo, pero no qué hizo.

## Pendiente: revisión de seguridad externa

La aplicación comprueba que nadie, tampoco el servidor, se ponga en medio de las dos PC. Lo hace el módulo `crates/trust` con la biblioteca [`spake2`](https://crates.io/crates/spake2), que **no tiene una auditoría independiente**. La revisión externa de la etapa 5 tiene que cubrir `crates/trust` completo y cómo usa esa biblioteca. Hasta entonces, no usar con clientes.
