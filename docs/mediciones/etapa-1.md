# Mediciones de la etapa 1

## Tarea 5: retraso del clic a la imagen (24 de diciembre de 2026)

**Veredicto: la meta de retraso no se cumple.** El p95 de `lan` es de 192 a 233 ms (meta: 60 ms) y el de `internet`, de 219 a 245 ms (meta: 110 ms). Los dos la superan en mucho más del 25 %, así que el plan pide parar y consultar antes de seguir. Tampoco se llega a 60 fps en `lan`: quedan en unos 50. Se cumplen los 30 fps de `software` y que en `loss` el retraso no crezca.

### Comparación con las metas

| Perfil | Meta | Tres ejecuciones | Desvío | Resultado |
|---|---|---|---|---|
| `lan` | p95 ≤ 60 ms | 222,1 / 233,2 / 192,3 ms | +270 % / +289 % / +221 % | **No se cumple** |
| `lan` | 60 fps | 49,9 / 50,1 / 49,3 | −17 % / −17 % / −18 % | **No se cumple** |
| `internet` | p95 ≤ 110 ms | 219,2 / 244,9 / 236,7 ms | +99 % / +123 % / +115 % | **No se cumple** |
| `software` | 30 fps | 38,7 / 34,3 / 35,5 | +29 % / +14 % / +18 % | Se cumple, con paradas de 2,5 a 3,9 s |
| `loss` | Sin crecimiento del primer al último cuarto | p95 285 → 154, 435 → 185, 626 → 178 ms | Baja | Se cumple |

Ni siquiera el último cuarto de las muestras, el mejor tramo, llega a la meta: en `lan` su p95 es de 110 a 117 ms (alrededor de +90 %).

### Equipo

- AMD Ryzen 7 2700X, 16 GB, AMD Radeon RX 580 2048SP (controlador 31.0.21927.6001), Windows 11 Pro 26300, plan de energía "Equilibrado", WebView2 159.
- Monitor a **1280 × 720 y 60 Hz**. No se cambió. La sonda amplía la imagen a 1920 × 1080 antes de codificar, porque las metas son para 1080p: codificar, enviar y decodificar cuestan lo de 1080p, pero la captura es de 720p.
- Era la PC de uso normal, con otros programas abiertos. La carga del procesador antes de cada ejecución fue casi siempre menor del 15 %, con picos sueltos de hasta el 22 %. Algo ajeno a la sonda cambiaba en pantalla unas 26 veces por segundo.

### Método

`tools/latency-probe`, en release, con las dos partes en la misma PC y conectadas por 127.0.0.1. El visor es el mismo `ViewerPeer` de la app del técnico, en WebView2.

1. El visor envía la posición por `pointer` y el clic por `input`.
2. Una ventana de la sonda cambia de color al recibirlo.
3. Se captura la pantalla, se convierte, se codifica y se envía. Solo se codifica cuando el transporte tiene lugar.
4. El visor encuentra la primera imagen con el color nuevo. El final es el `expectedDisplayTime` de `requestVideoFrameCallback`, no el momento en que se lee el color.

Detalles:

- 200 muestras por ejecución, con una espera al azar de 40 a 160 ms entre ellas para no ir al paso del monitor. Tres ejecuciones por perfil, de a una y alternando los perfiles. Cada una duró de 50 a 58 s en total.
- Antes de medir se esperan 3 s desde la conexión.
- Otra ventana se mueve todo el tiempo, para que haya 60 imágenes nuevas por segundo.
- Bitrate fijo de 10 Mbps, elegido antes de medir. Todavía no hay control de calidad (Tarea 10).
- Una muestra sin ver en 2 s cuenta como perdida, y entra en los percentiles como 2000 ms. Pasados 52 s no se empiezan más: las que faltan figuran como "sin tomar".
- El desglose une cada imagen mostrada con la capturada por su marca de tiempo. Los relojes de las dos partes se comparan con un error máximo de 0,9 ms, que afecta a las etapas pero no al total.

### Qué incluye y qué no

**Incluye:** el envío del clic, la reacción de la ventana, la espera a que Windows componga la pantalla, la captura, la conversión, la codificación, la red simulada, el búfer y la decodificación de WebView2 y la espera al siguiente refresco.

**No incluye:**

- El mouse del técnico y su paso por la app, `SendInput` en el cliente (Tarea 9) y lo que tarde un programa real en reaccionar.
- Lo que Windows y el monitor tarden después del momento que el navegador prevé.

**En qué se distingue de dos PC:**

- Una sola placa y un solo procesador hacen el trabajo de los dos lados. Con dos PC cada una tendría menos carga.
- No hay red real: ni Wi-Fi, ni tarjetas, ni routers. `internet` y `loss` solo añaden demora y pérdida, sin límite de capacidad.
- La ventana del visor se excluye de la captura para que no se vea a sí misma, pero comparte el monitor.

### Todas las ejecuciones

Tiempos en ms. "Parada" es el mayor tiempo sin capturar porque el transporte no tenía lugar.

| Perfil | p50 | p95 | Máx. | fps | Perdidas | Sin tomar | Parada | 1.er cuarto p50 / p95 | Último cuarto p50 / p95 |
|---|---|---|---|---|---|---|---|---|---|
| `lan` 1 | 114,0 | 222,1 | 885,2 | 49,9 | 0 | 0 | 1059 | 143,5 / 296,6 | 90,6 / 110,5 |
| `lan` 2 | 118,8 | 233,2 | 922,7 | 50,1 | 0 | 0 | 1041 | 149,8 / 280,7 | 92,6 / 117,4 |
| `lan` 3 | 104,7 | 192,3 | 737,8 | 49,3 | 0 | 0 | 1091 | 152,0 / 345,1 | 86,7 / 117,4 |
| `internet` 1 | 139,5 | 219,2 | 870,6 | 51,5 | 0 | 0 | 832 | 154,0 / 237,4 | 123,1 / 136,7 |
| `internet` 2 | 146,8 | 244,9 | 1007,8 | 50,5 | 0 | 2 | 972 | 186,4 / 317,9 | 127,4 / 137,7 |
| `internet` 3 | 138,1 | 236,7 | 852,2 | 51,2 | 0 | 0 | 819 | 154,1 / 252,1 | 126,6 / 137,2 |
| `loss` 1 | 139,4 | 284,6 | 873,2 | 47,5 | 0 | 2 | 929 | 149,9 / 284,6 | 136,4 / 154,4 |
| `loss` 2 | 152,5 | 435,0 | 1444,1 | 49,4 | 0 | 16 | 931 | 160,9 / 435,0 | 149,7 / 185,2 |
| `loss` 3 | 138,3 | 362,3 | 1426,2 | 45,9 | 0 | 8 | 1143 | 145,0 / 625,8 | 139,1 / 177,7 |
| `software` 1 | 96,9 | 213,4 | 2000 (perdida) | 38,7 | 1 | 0 | 2536 | 97,2 / 283,3 | 97,9 / 139,3 |
| `software` 2 | 92,8 | 224,7 | 2000 (perdida) | 34,3 | 2 | 0 | 3926 | 103,8 / 236,5 | 89,4 / 942,7 |
| `software` 3 | 92,6 | 240,1 | 2000 (perdida) | 35,5 | 1 | 0 | 3337 | 122,8 / 213,4 | 85,7 / 251,2 |

En 1 a 9 muestras por ejecución (12 a 22 en `software`) el visor se saltó la imagen anterior a la que mostró el color, que pudo traerlo antes: su retraso real puede ser una imagen menor.

### Dónde se va el tiempo

Rango de las tres ejecuciones, p50 y p95 en ms. Los percentiles de las etapas no se suman.

| Etapa | `lan` p50 | `lan` p95 | `software` p50 | `software` p95 |
|---|---|---|---|---|
| Clic hasta la PC del cliente | 0,5–0,6 | 0,6–0,8 | 0,5–0,6 | 0,7–0,9 |
| Pintar la ventana | 0,1–0,2 | 0,2 | 0,2 | 0,2–0,3 |
| Hasta capturarla (composición, imagen anterior y espera de lugar para enviar) | 19,7–20,3 | 42,8–55,2 | 26,8–27,5 | 76,9–137,1 |
| Conversión (solo encargarla; se ejecuta durante la codificación) | 0,6 | 0,7 | 0,6 | 0,7–0,8 |
| Codificación | 11,4–11,5 | 12,4–12,5 | 4,9–5,5 | 5,9–6,6 |
| Envío hasta el último paquete | 1,5–1,6 | 9,7–9,9 | 13,7–14,3 | 16,7–17,2 |
| **Búfer y decodificación en WebView2** | **53,1–68,2** | **111,0–142,4** | **25,5–32,3** | **71,1–127,3** |
| De eso, decodificación | 0,7–0,8 | 1,1–1,4 | 0,8 | 1,2–1,5 |
| Hasta el refresco previsto | 16,3 | 16,5–16,6 | 16,4 | 16,6 |

En `internet`, el clic y el envío suman unos 40 ms más, como se esperaba; el resto es parecido.

Lo que muestran los datos:

1. **El búfer de WebView2 es la mayor parte.** Retiene cada imagen 50 a 70 ms de mediana en `lan`, aunque se le pide `jitterBufferTarget = 0`. Decodificar tarda menos de 1 ms. La espera es mayor al principio y va bajando.
2. **Hay paradas de alrededor de 1 s.** En una ejecución previa de diagnóstico, con el mismo recorrido y registro por imagen, coincidían con los keyframes, que se piden cada 10 s: cada uno ocupa unos 390 KB y el transporte tardaba de 0,5 a 0,9 s en sacarlo, sin capturar mientras tanto.
3. **La capacidad estimada es muy baja para una conexión local.** `lan` va de 1,1 a 6,2 Mbps, y `software` de 0,26 a 1,35 Mbps, sin perder paquetes. Con 10 Mbps fijos en el codificador, esa estimación hace lentos los keyframes. En `software` son de unos 137 KB y aun así causan las paradas más largas.

Es probable que las paradas también agranden el búfer de WebView2, porque llegan imágenes muy irregulares, pero no se ha comprobado. Tampoco se sabe cuánto mejoraría ajustar el bitrate a la estimación: eso es de la Tarea 10 y aquí no se probó, para no cambiar la prueba en busca de la meta.

### Hardware o software

Por software la mediana es menor, 92,6 a 96,9 ms frente a 104,7 a 118,8 ms. El p95 es parecido (213 a 240 frente a 192 a 233 ms). A cambio, por software hay menos fps (34 a 39 frente a unos 50), muestras perdidas y paradas de hasta 3,9 s. Con estos datos ninguno es claramente mejor.

### Captura en reposo

El bucle que mira cada 1 ms si hay cambios, en release y durante 20 s: **3,67 / 3,51 / 4,92 % de un núcleo** (0,2 a 0,3 % del procesador). La pantalla no estaba quieta: otro programa la cambiaba unas 26 veces por segundo, y copiar esas imágenes está incluido. Con la pantalla quieta de verdad falta medirlo; estas cifras deberían ser un máximo.

Por lo mismo se descartó un perfil sin la ventana en movimiento, que se probó tres veces: seguía habiendo unos 48 fps, con p95 de 232,6 / 200,3 / 200,3 ms.

### Colores

Catorce colores conocidos (negro, blanco, grises, primarios, secundarios y tres mezclas), leídos en la página y en el monitor. Ambas lecturas coinciden.

- **Hardware:** error máximo de 2 sobre 255. Que AMD no declare la matriz de color no afecta aquí: no hace falta corregir nada.
- **Software:** error máximo de 4 en trece colores. El blanco no se pudo comparar: a los 2 s aún se veía el gris anterior, por una de las paradas descritas. En una pasada previa, su error fue de 1.

### Cambios a la sonda antes de estas ejecuciones

Las primeras pruebas dieron p95 de 297,5 y 196,2 ms en `lan`. En la primera, leer el color copiaba la imagen entera desde la placa y llegó a tardar 480 ms, lo que retrasaba las imágenes siguientes. Se cambió para leer solo un punto (22 a 25 ms como máximo). También se acortaron las pausas entre clics para no pasar de 60 s. Las metas, el número de muestras y el límite de 2 s no se tocaron.

Después de estas ejecuciones solo se quitó el perfil sin movimiento. Una comprobación posterior de `lan` con el programa final dio lo mismo: p50 de 104,7 ms, p95 de 200,6 ms y 52,5 fps, sin pérdidas.

### Cómo repetirlo

```
npm ci --prefix apps/technician
npm run build:probe --prefix apps/technician
cargo build --release -p latency-probe
target\release\latency-probe.exe lan
```

Perfiles: `lan`, `internet`, `loss`, `software`, `colours`, `colours-software` y `still-capture`. Abre ventanas pequeñas arriba a la izquierda y las cierra al terminar. No hay que tapar esa zona mientras mide.
