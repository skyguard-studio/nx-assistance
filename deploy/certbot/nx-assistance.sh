#!/bin/sh
# Certbot lo ejecuta cada vez que renueva el certificado. Va en
# /etc/letsencrypt/renewal-hooks/deploy/. Los pasos están en deploy/README.md.
set -e

# coturn no puede leer donde lo deja certbot.
origen=/etc/letsencrypt/live/nx-assistance
install -d -o root -g turnserver -m 750 /etc/coturn/certs
install -o root -g turnserver -m 640 "$origen/fullchain.pem" "$origen/privkey.pem" /etc/coturn/certs/

# Los dos lo vuelven a leer sin cortar las sesiones.
if systemctl is-active --quiet coturn; then
    systemctl kill --kill-whom=main --signal=SIGUSR2 coturn
fi
if systemctl is-active --quiet nginx; then
    systemctl reload nginx
fi
