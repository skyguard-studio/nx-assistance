# Poner en marcha el relé

El relé une a dos PC que no pueden conectarse entre sí directamente. Solo ve datos cifrados: ni él ni quien lo administre pueden ver la pantalla ni las teclas.

Se usa [coturn](https://github.com/coturn/coturn), un programa libre. Su configuración es [`coturn/turnserver.conf`](coturn/turnserver.conf). **Todavía no se ha probado en un servidor real.**

## Qué hace falta

- Un servidor (VPS) con **Ubuntu 24.04**, IPv4 pública y cerca de los clientes. Todo el video de las sesiones con relé entra y sale por él: hasta 20 Mbps por sesión en cada sentido, unos 9 GB por hora. Conviene mirar cuánto tráfico incluye el plan.
- Un nombre, por ejemplo `relay.midominio.com`, con un registro DNS de tipo **A** que apunte a esa IP. No crear uno de tipo AAAA.
- El puerto 443 libre en esa IP. Si el servidor de NX u otra web también lo necesitan, deben ir en otra IP u otro servidor.

En los pasos, cambia `relay.midominio.com` por tu nombre. Los comandos se escriben en el servidor, conectado por SSH.

## 1. Instalar

```bash
sudo apt update && sudo apt upgrade
sudo apt install coturn certbot openssl
sudo systemctl stop coturn
```

## 2. Abrir los puertos

| Puerto | Para qué |
|---|---|
| 22 TCP | Administrar el servidor por SSH |
| 80 TCP | Obtener y renovar el certificado |
| 443 TCP | Relé por TLS |
| 3478 UDP | Relé por UDP |
| 49152 a 50175 UDP | Datos de las sesiones |

Abre primero el 22: si falta, pierdes el acceso al servidor.

```bash
sudo ufw allow 22/tcp
sudo ufw allow 80/tcp
sudo ufw allow 443/tcp
sudo ufw allow 3478/udp
sudo ufw allow 49152:50175/udp
sudo ufw enable
```

Muchos proveedores tienen además su propio cortafuegos en la página web. Hay que abrir ahí los mismos puertos.

## 3. Certificado

```bash
sudo certbot certonly --standalone -d relay.midominio.com
```

El certificado se renueva solo, pero coturn no puede leerlo donde queda. Este archivo le deja una copia cada vez que se renueva:

```bash
sudo tee /etc/letsencrypt/renewal-hooks/deploy/coturn.sh > /dev/null <<'FIN'
#!/bin/sh
set -e
origen=/etc/letsencrypt/live/relay.midominio.com
install -d -o root -g turnserver -m 750 /etc/coturn/certs
install -o root -g turnserver -m 640 "$origen/fullchain.pem" "$origen/privkey.pem" /etc/coturn/certs/
systemctl restart coturn
FIN
sudo chmod 755 /etc/letsencrypt/renewal-hooks/deploy/coturn.sh
```

Reiniciar coturn corta las sesiones que pasan por él. Ocurre cada dos meses, aproximadamente.

## 4. Configurar

1. Crea el secreto. Es la llave del relé: quien lo tenga puede usarlo. No lo envíes por chat ni por correo, y no lo guardes en el repositorio.

   ```bash
   openssl rand -hex 32
   ```

2. Copia el contenido de `coturn/turnserver.conf` a `/etc/turnserver.conf` y cambia todo lo que dice `CAMBIAR`:

   ```bash
   sudo nano /etc/turnserver.conf
   ```

3. Protege el archivo y permite a coturn usar el puerto 443, reservado normalmente al administrador:

   ```bash
   sudo chown root:turnserver /etc/turnserver.conf
   sudo chmod 640 /etc/turnserver.conf
   sudo install -d /etc/systemd/system/coturn.service.d
   printf '[Service]\nAmbientCapabilities=CAP_NET_BIND_SERVICE\n' | sudo tee /etc/systemd/system/coturn.service.d/puerto.conf
   sudo systemctl daemon-reload
   ```

4. Copia el certificado y arranca:

   ```bash
   sudo /etc/letsencrypt/renewal-hooks/deploy/coturn.sh
   sudo systemctl enable coturn
   ```

## 5. Comprobar

**Está en marcha.** Debe decir `active (running)`:

```bash
systemctl status coturn
```

**Escucha donde debe.** Debe aparecer `turnserver` en el 443 (tcp) y en el 3478 (udp):

```bash
sudo ss -lntup | grep turnserver
```

**Aceptó la lista de direcciones prohibidas.** Debe mostrar una línea `Black listing` por cada `denied-peer-ip`:

```bash
sudo journalctl -u coturn | grep "Black listing"
```

**El certificado es válido.** Debe terminar con `Verify return code: 0 (ok)`:

```bash
openssl s_client -connect relay.midominio.com:443 -servername relay.midominio.com < /dev/null | grep "Verify return code"
```

**No deja llegar a redes privadas.** Este programa viene con coturn. Debe fallar con `403` (`Forbidden IP`), y no terminar con mensajes enviados y recibidos. Cambia `IP_DEL_SERVIDOR` por la de `listening-ip`:

```bash
sudo sh -c 'turnutils_uclient -v -c -n 1 -e 10.0.0.1 -W "$(sed -n s/^static-auth-secret=//p /etc/turnserver.conf)" IP_DEL_SERVIDOR'
```

**Funciona desde fuera.** Crea en el servidor unas credenciales que duran una hora:

```bash
usuario="$(( $(date +%s) + 3600 )):prueba"
secreto="$(sudo sed -n 's/^static-auth-secret=//p' /etc/turnserver.conf)"
printf '%s' "$usuario" | openssl dgst -sha1 -hmac "$secreto" -binary | base64
echo "$usuario"
```

La primera línea es la contraseña y la segunda el usuario. En tu PC, abre <https://webrtc.github.io/samples/src/content/peerconnection/trickle-ice/> y prueba, una por vez, estas direcciones con ellas:

- `turn:relay.midominio.com:3478?transport=udp`
- `turns:relay.midominio.com:443?transport=tcp`

Marca "relay" y pulsa "Gather candidates". Con cada una debe aparecer una fila de tipo `relay` con la IP pública del servidor.

## Lo que usará el servidor de NX

- Las dos direcciones de arriba. La app elige UDP si funciona y TLS si no.
- El mismo secreto, para calcular las credenciales de cada sesión. El identificador debe ser distinto en cada sesión, porque el límite `user-quota` se cuenta por identificador.
- Un vencimiento más largo que la sesión más larga prevista. No está comprobado si coturn renueva una sesión en curso cuando sus credenciales ya vencieron.

## Mantenimiento

- `sudo apt update && sudo apt upgrade` al menos una vez al mes. El relé está expuesto a internet y coturn ha tenido fallos de seguridad.
- Si el secreto se filtra, crea otro, cámbialo en `/etc/turnserver.conf` y en el servidor de NX, y ejecuta `sudo systemctl restart coturn`.

## Pendiente: revisión de seguridad externa

La app comprueba que nadie, tampoco el servidor, se ponga en medio de las dos PC. Lo hace el módulo `crates/trust` con la biblioteca [`spake2`](https://crates.io/crates/spake2), que **no tiene una auditoría independiente**. La revisión externa de la etapa 5 debe cubrir `crates/trust` completo y cómo usa esa biblioteca. Hasta entonces, no usar con clientes.
