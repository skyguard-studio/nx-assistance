# El servidor de NX Assistance con el relé de Cloudflare. Se hace en el mismo
# equipo donde va a andar, con docker compose. Los pasos están en
# deploy/homelab/README.md.

# La misma versión que rust-toolchain.toml. Trae el compilador de C que necesita
# el TLS con Cloudflare.
FROM rust:1.97.1-alpine AS programa
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p nx-server --features cloudflare

# Nada más que el programa y la lista de autoridades con que comprueba que del
# otro lado está Cloudflare. No hay consola ni otros programas.
FROM scratch
COPY --from=programa /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=programa /src/target/release/nx-server /usr/local/bin/nx-server
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/nx-server"]
CMD ["/run/secrets/config"]
