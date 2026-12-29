# Mediciones de la etapa 1

## Tarea 5: retraso del clic a la imagen (24 de diciembre de 2026)

**Veredicto: la meta de retraso no se cumple.** El p95 de `lan` es de 192 a 233 ms (meta: 60 ms) y el de `internet`, de 219 a 245 ms (meta: 110 ms). Los dos la superan en mucho más del 25 %, así que el plan pide parar y consultar antes de seguir. Tampoco se llega a 60 fps en `lan`: quedan en unos 50. Se cumplen los 30 fps de `software` y que en `loss` el retraso no crezca.

> **Correcciones posteriores (Tarea 5b).** Las cifras de esta sección no se han cambiado, pero hay que leerlas así:
>
> - **Los percentiles de los clics esconden las paradas.** Cada clic espera a que se vea el anterior, así que una parada de 1 s da una sola muestra y el resto del tiempo da muchas. El p95 parece mejor de lo que nota una persona. La Tarea 5b añade el retraso en cualquier instante, que no tiene ese sesgo.
> - Por eso **no es fiable comparar aquí el p95** de hardware con el de software, ni el del primer cuarto de `loss` con el del último.
> - "Búfer y decodificación en WebView2" incluye también la espera a que el navegador componga la imagen.
> - Las tres ejecuciones de `loss` usan las mismas semillas al azar: no son tres casos independientes de pérdida.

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
- Monitor a **1280 × 720 y 60 Hz**. No se cambió. (Puede que ese fuera el secundario: ver la Tarea 8c.) La sonda amplía la imagen a 1920 × 1080 antes de codificar, porque las metas son para 1080p: codificar, enviar y decodificar cuestan lo de 1080p, pero la captura es de 720p.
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

Perfiles: `lan`, `internet`, `loss`, `slow`, `software`, `colours`, `colours-software` y `still-capture`. Abre ventanas pequeñas arriba a la izquierda y las cierra al terminar. No hay que tapar esa zona mientras mide.

## Tarea 5b: sin paradas y con la capacidad bien estimada (25 de diciembre de 2026)

> **Metas vigentes.** Esta sección compara con las metas originales. El 25 de diciembre de 2026, después de estas mediciones, se cambiaron de acuerdo con el usuario: `lan` hasta 100 ms y 55 fps, `internet` hasta 140 ms. Lo medido aquí las cumple. Las originales quedan como aspiración.

**Veredicto: las paradas han desaparecido, pero la meta de retraso sigue sin cumplirse.** En `lan` el p95 baja de 213–263 a 83–92 ms (meta: 60 ms) y en `internet`, de 206–233 a 121–129 ms (meta: 110 ms). En los dos perfiles y en `software` ya no hay ningún instante con más de 250 ms de retraso; antes eran del 5 al 25 % del tiempo. `lan` queda en 57,5 a 57,9 fps, sin llegar a 60.

**Lo que queda del búfer de WebView2: unos 20 ms de mediana** (19,4 a 23,8 en `lan`), de los 66 a 69 que había. La mayor parte la causaban las paradas y el envío lento, no el búfer.

### Comparación con las metas

Una meta de retraso solo se da por cumplida si la cumplen el p95 de los clics **y** el de cualquier instante.

| Perfil | Meta | p95 de los clics | p95 en cualquier instante | Resultado |
|---|---|---|---|---|
| `lan` | p95 ≤ 60 ms | 82,7 / 91,7 / 82,9 ms (+38 % / +53 % / +38 %) | 77,3 / 80,8 / 77,3 ms (+29 % / +35 % / +29 %) | **No se cumple** |
| `lan` | 60 fps | 57,6 / 57,9 / 57,5 | | **No se cumple** (−4 %) |
| `internet` | p95 ≤ 110 ms | 121,0 / 122,7 / 128,6 ms (+10 % / +12 % / +17 %) | 95,8 / 97,8 / 96,6 ms | **No se cumple**, por los clics |
| `software` | 30 fps | 57,4 / 57,7 / 57,7 | | Se cumple |
| `loss` | Sin crecimiento del primer al último cuarto | p50 116 → 121, 118 → 116, 120 → 121 ms; p95 199 → 166, 203 → 155, 253 → 197 ms | | Se cumple, con las reservas de arriba sobre los cuartos |

### El retraso en cualquier instante

Para instantes cada 5 ms de toda la medición: cuánto falta hasta que se muestra la primera imagen capturada en ese momento o después. Un instante sin imagen posterior cuenta como el tiempo que queda hasta el final. No incluye el envío del clic ni pintar la ventana: menos de 1 ms en `lan`, unos 22 ms en `internet` y `loss`. Por eso en estos dos perfiles sale bastante más bajo que el de los clics.

### Antes y después

"Antes" es el código de la Tarea 5 (`92f1b54`) con la sonda nueva. Las 24 ejecuciones son de 200 muestras, de a una; salvo la primera de "antes" en `lan`, que es de unas horas antes, se alternaron. Tiempos en ms.

| Ejecución | Clics p50 / p95 / máx. | Hasta `presentedAt` p50 / p95 | Cualquier instante p50 / p95 / máx. | Tiempo con más de 250 ms | fps | Parada |
|---|---|---|---|---|---|---|
| `lan` antes 1 | 118,9 / 213,1 / 950,5 | 102,6 / 196,5 | 120,4 / 372,3 / 1041,5 | 7,7 % | 48,8 | 974 |
| `lan` antes 2 | 123,2 / 243,7 / 857,8 | 107,0 / 227,1 | 134,7 / 373,4 / 1140,4 | 8,8 % | 48,6 | 1066 |
| `lan` antes 3 | 117,5 / 262,8 / 714,5 | 102,0 / 255,1 | 113,6 / 322,4 / 962,5 | 8,8 % | 48,6 | 975 |
| `lan` después 1 | 71,5 / 82,7 / 83,9 | 55,3 / 66,6 | 60,8 / 77,3 / 96,7 | 0,0 % | 57,6 | 90 |
| `lan` después 2 | 73,1 / 91,7 / 100,7 | 56,6 / 75,3 | 62,7 / 80,8 / 99,5 | 0,0 % | 57,9 | 92 |
| `lan` después 3 | 70,7 / 82,9 / 83,8 | 54,4 / 66,5 | 59,8 / 77,3 / 96,3 | 0,0 % | 57,5 | 80 |
| `internet` antes 1 | 138,6 / 233,0 / 901,3 | 122,2 / 216,5 | 110,7 / 316,4 / 1026,4 | 6,2 % | 49,7 | 901 |
| `internet` antes 2 | 144,7 / 232,2 / 886,0 | 128,2 / 215,7 | 115,0 / 284,4 / 981,8 | 5,4 % | 50,9 | 870 |
| `internet` antes 3 | 135,5 / 206,4 / 801,6 | 119,2 / 189,9 | 105,9 / 262,1 / 913,5 | 5,2 % | 51,3 | 811 |
| `internet` después 1 | 111,2 / 121,0 / 131,8 | 94,9 / 104,7 | 79,6 / 95,8 / 114,8 | 0,0 % | 57,2 | 50 |
| `internet` después 2 | 112,1 / 122,7 / 135,1 | 95,8 / 106,5 | 81,4 / 97,8 / 118,6 | 0,0 % | 57,4 | 70 |
| `internet` después 3 | 112,7 / 128,6 / 137,4 | 96,4 / 112,3 | 79,6 / 96,6 / 119,3 | 0,0 % | 57,2 | 67 |
| `loss` antes 1 | 140,5 / 585,1 / 1079,8 | 124,2 / 568,8 | 109,4 / 330,3 / 1100,3 | 6,1 % | 47,6 | 999 |
| `loss` antes 2 | 138,6 / 507,4 / 1506,4 | 122,3 / 490,9 | 105,6 / 403,0 / 1711,5 | 6,5 % | 49,0 | 1590 |
| `loss` antes 3 | 143,6 / 578,1 / 1160,5 | 127,1 / 561,5 | 110,0 / 318,4 / 1168,1 | 6,0 % | 47,2 | 1069 |
| `loss` después 1 | 117,9 / 217,7 / 677,5 | 101,5 / 201,3 | 86,7 / 153,0 / 372,5 | 0,45 % | 40,3 | 126 |
| `loss` después 2 | 116,4 / 171,0 / 623,2 | 100,1 / 154,5 | 85,4 / 127,0 / 251,5 | 0,01 % | 44,5 | 123 |
| `loss` después 3 | 120,8 / 245,4 / 573,4 | 104,4 / 228,8 | 87,4 / 136,8 / 256,8 | 0,05 % | 41,5 | 125 |
| `software` antes 1 | 86,3 / 195,7 / 2000,0 | 70,0 / 179,1 | 75,3 / 1822,2 / 3993,4 | 17,5 % | 36,3 | 3949 |
| `software` antes 2 | 91,3 / 216,7 / 2000,0 | 74,9 / 200,2 | 80,0 / 1267,4 / 2974,4 | 13,8 % | 37,9 | 2920 |
| `software` antes 3 | 85,7 / 176,6 / 2000,0 | 69,2 / 160,8 | 80,7 / 2535,1 / 4312,0 | 24,8 % | 34,2 | 4236 |
| `software` después 1 | 62,6 / 82,7 / 83,9 | 46,3 / 66,5 | 54,9 / 71,8 / 90,1 | 0,0 % | 57,4 | 128 |
| `software` después 2 | 60,4 / 82,0 / 83,7 | 44,2 / 65,5 | 54,4 / 71,9 / 88,6 | 0,0 % | 57,7 | 134 |
| `software` después 3 | 62,2 / 82,0 / 83,7 | 45,8 / 65,8 | 54,5 / 72,0 / 89,3 | 0,0 % | 57,7 | 135 |

| Ejecución | Perdidas / sin tomar | Estimación más baja / más alta / última (Mbps) | Keyframes (KB) | Búfer medio según WebView2 (ms) |
|---|---|---|---|---|
| `lan` antes 1 | 0 / 0 | 1,1 / 6,8 / 6,8 | 6: 161 a 454 | 64,7 |
| `lan` antes 2 | 0 / 0 | 1,3 / 6,7 / 6,7 | 6: 160 a 439 | 72,4 |
| `lan` antes 3 | 0 / 0 | 1,1 / 6,9 / 6,7 | 6: 157 a 409 | 66,0 |
| `lan` después 1 | 0 / 0 | 4,0 / 40,2 / 37,3 | 1: 141 | 8,9 |
| `lan` después 2 | 0 / 0 | 4,0 / 39,5 / 38,0 | 1: 146 | 11,5 |
| `lan` después 3 | 0 / 0 | 4,0 / 41,8 / 38,8 | 1: 130 | 8,9 |
| `internet` antes 1 | 0 / 3 | 1,1 / 6,7 / 6,4 | 6: 161 a 453 | 42,3 |
| `internet` antes 2 | 0 / 0 | 1,1 / 6,7 / 6,4 | 6: 160 a 439 | 46,1 |
| `internet` antes 3 | 0 / 0 | 1,1 / 6,9 / 6,2 | 6: 157 a 409 | 38,9 |
| `internet` después 1 | 0 / 0 | 4,0 / 46,6 / 42,1 | 1: 132 | 7,9 |
| `internet` después 2 | 0 / 0 | 4,0 / 48,0 / 43,5 | 1: 78 | 9,7 |
| `internet` después 3 | 0 / 0 | 4,0 / 44,0 / 41,2 | 1: 128 | 8,8 |
| `loss` antes 1 | 0 / 8 | 2,7 / 6,5 / 6,4 | 6: 162 a 458 | 39,4 |
| `loss` antes 2 | 0 / 6 | 1,6 / 6,6 / 6,0 | 6: 146 a 364 | 32,6 |
| `loss` antes 3 | 0 / 11 | 2,3 / 6,5 / 3,1 | 6: 157 a 409 | 37,5 |
| `loss` después 1 | 0 / 0 | 4,0 / 15,6 / 15,6 | 1: 53 | 24,6 |
| `loss` después 2 | 0 / 0 | 4,0 / 44,3 / 43,5 | 1: 53 | 19,2 |
| `loss` después 3 | 0 / 0 | 4,0 / 43,5 / 43,5 | 1: 53 | 23,3 |
| `software` antes 1 | 1 / 0 | 0,3 / 5,9 / 1,3 | 5: 158 a 158 | 29,7 |
| `software` antes 2 | 1 / 0 | 0,3 / 6,6 / 1,3 | 5: 124 a 124 | 35,4 |
| `software` antes 3 | 4 / 0 | 0,2 / 6,1 / 0,3 | 6: 140 a 140 | 38,0 |
| `software` después 1 | 0 / 0 | 4,0 / 43,2 / 18,9 | 1: 93 | 8,6 |
| `software` después 2 | 0 / 0 | 4,0 / 36,3 / 18,8 | 1: 90 | 8,7 |
| `software` después 3 | 0 / 0 | 4,0 / 40,1 / 14,2 | 1: 93 | 9,1 |

Leer el color tardó de 2,0 a 2,3 ms de mediana. El visor se saltó como máximo 2 imágenes seguidas.

### Dónde se va el tiempo

Rango de las tres ejecuciones, en ms. Los percentiles de las etapas no se suman.

| Etapa | `lan` antes p50 / p95 | `lan` después p50 / p95 | `software` antes p50 / p95 | `software` después p50 / p95 |
|---|---|---|---|---|
| Clic hasta la PC del cliente | 0,6 / 0,7–0,8 | 0,6 / 0,7 | 0,5–0,6 / 0,8–0,9 | 0,5–0,6 / 0,8–0,9 |
| Pintar la ventana | 0,1 / 0,2 | 0,1 / 0,2 | 0,2 / 0,2–0,3 | 0,2 / 0,2–0,3 |
| Hasta capturarla | 20,6–20,9 / 49,6–57,9 | 18,7–19,5 / 31,4–33,5 | 25,0–28,3 / 49,8–124,3 | 17,4–18,6 / 32,2–33,6 |
| Conversión | 0,6 / 0,7 | 0,6 / 0,7 | 0,6 / 0,7 | 0,6 / 0,7 |
| Codificación | 11,4–11,5 / 12,4 | 11,4 / 12,3–12,5 | 5,0–5,1 / 5,8–6,1 | 5,1–5,3 / 6,0–6,2 |
| Envío hasta el último paquete | 1,1–1,8 / 10,0–10,9 | 0,6 / 0,7–0,9 | 13,5–13,6 / 15,7–17,0 | 0,8 / 1,0–1,1 |
| **Búfer, decodificación y composición en WebView2** | **66,4–68,7 / 129,8–152,9** | **19,4–23,8 / 31,1–35,5** | **21,3–24,2 / 44,7–96,0** | **20,6–21,6 / 31,1–32,7** |
| De eso, decodificación | 0,7 / 1,1–1,3 | 0,7 / 1,0 | 0,8 / 1,1–1,2 | 0,8 / 1,3–1,7 |
| Hasta el refresco previsto | 16,3 / 16,6 | 16,3–16,4 / 16,4–16,5 | 16,4 / 16,6 | 16,3 / 16,5 |

De los unos 20 ms que quedan en WebView2, él mismo cuenta de 9 a 12 en su búfer; el resto es sobre todo esperar a la composición. Aunque esa etapa desapareciera, el p95 de `lan` quedaría, restando, cerca de los 60 ms y sin margen: las otras etapas grandes son la captura (19), la codificación por hardware (11) y el refresco (16).

### Causa de la estimación baja

`str0m` entrega los paquetes de uno en uno y pide un turno entre ellos. El temporizador de tokio cuenta en milisegundos y tarda de 1 a 2 ms aunque el turno sea inmediato. Así no salían más de unos 6 Mbps con paquetes de 1250 bytes, ni más de 1,3 con los de relleno de 240. Las pruebas de capacidad, pensadas para 48 Mbps durante 15 ms, tardaban unos 105 ms, y `str0m` tomaba por capacidad de la red la velocidad de nuestro propio bucle. No había pérdidas ni señales de congestión. Lo mismo alargaba los keyframes: 455 KB son 364 paquetes, más de medio segundo.

### Qué dio cada cambio

De una a tres ejecuciones de `lan` tras cada uno, en ms; cada cambio incluye los anteriores.

| Cambio | `lan`: p95 de los clics / en cualquier instante / máx. en cualquier instante | Qué aportó |
|---|---|---|
| Antes | 213–263 / 322–373 / 963–1140 | |
| Esperas cortas a tiempo | 83 / 77 / 185–201 | Casi toda la mejora: la estimación pasa de unos 6,8 a unos 40 Mbps |
| Buscar capacidad según lo medido | 82 / 79 / 148 | Nada en `lan`. En una red simulada de 1 Mbps evita que las pruebas, ya rápidas, retrasen la imagen 750 ms (queda en 67) |
| Sin keyframes periódicos | 83 / 77–78 / 94–98 | Quita los picos que quedaban, cada 10 s |
| Keyframes en 250 ms | 82–83 / 77–78 / 95–96 | Nada en `lan`, donde sobra capacidad. Cuenta en redes lentas |
| El ritmo sigue a la estimación | 83–92 / 77–81 / 96–100 | Nada en `lan`; las cifras quedan dentro de la variación entre ejecuciones |

Se probó y se descartó: empezar suponiendo 1 o 2 Mbps en lugar de 4 (con una avalancha de paquetes falsos se decodificaban 21 y 46 imágenes de 120, en vez de 108) y retener la segunda imagen hasta la primera medida (92 de 120, sin necesidad).

### Tamaño de los keyframes

Tiempo de envío de un keyframe de 1080p lleno de texto, al ritmo del codificador. Son tres por caso: al empezar, en movimiento y con la pantalla quieta.

| Ritmo | Hardware (ms) | Software (ms) |
|---|---|---|
| 1 Mbps | 1066 / 1065 / 663 | 1083 / 1082 / 695 |
| 2 Mbps | 533 / 532 / 331 | 541 / 541 / 347 |
| 3 Mbps | 355 / 355 / 226 | 361 / 360 / 231 |
| 5 Mbps | 244 / 244 / 182 | 229 / 229 / 229 |
| 10 Mbps | 180 / 180 / 152 | 225 / 225 / 216 |
| 20 Mbps | 137 / 137 / 132 | 236 / 236 / 243 |

**Por debajo de unos 5 Mbps, los 250 ms no se cumplen con ninguno de los dos**: ni con la compresión máxima cabe una pantalla así en 1080p. Reducir la imagen se midió en la Tarea 10: llega antes, pero su texto no se puede leer.

- El tamaño del búfer de control de ritmo no sirve: AMD lo acepta, pero con el más pequeño que se probó los keyframes aún tardaban unos 390 ms a 10 Mbps. El límite de compresión sí lo respeta, imagen a imagen.
- El codificador de Windows acepta los mismos límites y no los aplica una vez en marcha. Con ritmo constante, además, podía quedarse en 51 Mbps con 2 pedidos tras un keyframe. Ahora la compresión de cada imagen la decide nuestro código, y subir el ritmo ya no obliga a sustituirlo. La primera versión de ese control fallaba con una película en pantalla: está corregido más abajo.
- Un keyframe muy comprimido se lee, con manchas alrededor de las letras. Las imágenes siguientes lo aclaran en cerca de 1 s (de 17 a 40 dB por hardware a 10 Mbps, y de 22 a 35 por software). Con la pantalla quieta, quien captura tiene que volver a enviar la última imagen para que eso pase.

### Lo que empeora o queda pendiente

- **`loss` tiene menos fps: 40 a 45, frente a 47 a 49.** El codificador ya usa el ritmo que tiene, las imágenes ocupan unos 9 KB en vez de 1 y a cada una le toca más a menudo perder un paquete. Es la explicación probable, sin comprobar. Aun así, el tiempo con más de 250 ms baja del 6 % a menos del 0,5 %.
- Por software, una pantalla del todo nueva justo después de un desplazamiento puede tardar en salir unos 550 ms a 5 Mbps.
- No hay medidas con dos PC, con una red real lenta, ni con placas de Intel o NVIDIA.

### Ronda 1: películas con el codificador de Windows

Las 24 ejecuciones de arriba son anteriores a este cambio. La revisión encontró que, con contenido normal, el control del ritmo por software no servía: solo miraba si la cola crecía dos imágenes seguidas, y una imagen casi vacía en medio lo impedía. Ahora mira juntas las imágenes de los últimos 400 ms, y procura que cada una salga a tiempo para 30 por segundo.

Prueba con el codificador real: 1080p, últimos 5 s de 10. "Con espera" imita al transporte, que no deja capturar con más de 40 ms por enviar. Tiempo simulado, sin red.

| Película con ruido | Hardware: Mbps / fps con espera | Software antes | Software después |
|---|---|---|---|
| 16 % de la pantalla, 2 Mbps, imagen nueva cada refresco | 2,0 / 57 | 2,0 / 33 | 1,8 / 60 |
| Lo mismo, cada 2 refrescos | 2,0 / 60 | **9,6** / 46 | 1,9 / 60 |
| Lo mismo, cada 3 | 2,0 / 59 | **6,4** / 56 | 1,8 / 60 |
| Lo mismo, cada 4 | 2,0 / 58 | **4,8** / 45 | 1,8 / 60 |
| 16 % de la pantalla, 5 Mbps, cada refresco | 5,0 / 60 | 5,0 / **16** | 4,6 / 60 |
| Lo mismo, cada 2 | 5,0 / 60 | **9,6** / **16** | 4,5 / 60 |
| Lo mismo, cada 3 | 5,0 / 60 | **6,4** / **16** | 4,7 / 60 |
| Lo mismo, cada 4 | 4,9 / 56 | 4,8 / 45 | 4,8 / 45 |

Con la película en el 90 % de la pantalla, "antes" es una versión intermedia de esta misma ronda, que tomaba cada imagen por una pantalla nueva:

| 90 % de la pantalla | Hardware: Mbps / fps con espera | Software, versión intermedia | Software después |
|---|---|---|---|
| 5 Mbps, cada refresco / 2 / 3 / 4 | 4,8 a 4,9 / 49 a 53 | 4,3 a 4,6 / 60 | 4,1 a 4,3 / 60 |
| 10 Mbps, cada refresco | 9,9 / 56 | 9,0 / 60 | 9,0 / 60 |
| 10 Mbps, cada 2 | 9,9 / 55 | **14,4** / 59 | 9,1 / 60 |
| 10 Mbps, cada 3 | 10,0 / 55 | 10,4 / 60 | 9,1 / 60 |
| 10 Mbps, cada 4 | 9,9 / 57 | 8,8 / 60 | 8,3 / 60 |

En negrita, lo que no llega a 30 fps o pasa del ritmo pedido en más de un 25 %.

**Límite:** a 2 Mbps y con el 90 % de la pantalla salen 3,2 Mbps con imagen nueva en cada refresco y 2,5 cada dos. Es la compresión máxima: con 1 Mbps pedido salen los mismos. Con espera son 39 y 47 fps a 2 Mbps, y 19 a 1 Mbps.

Nuevas ejecuciones de 200 muestras, en ms:

| Ejecución | Clics p50 / p95 / máx. | Cualquier instante p50 / p95 / máx. | Tiempo con más de 250 ms | fps | Parada | Keyframe (KB) |
|---|---|---|---|---|---|---|
| `software` 1 | 68,5 / 82,8 / 99,5 | 58,5 / 77,6 / 96,9 | 0 % | 57,5 | 118 | 145 |
| `software` 2 | 66,0 / 83,3 / 97,9 | 56,9 / 76,2 / 96,2 | 0 % | 57,1 | 171 | 145 |
| `software` 3 | 63,5 / 81,6 / 100,6 | 56,4 / 74,9 / 100,1 | 0 % | 57,4 | 131 | 145 |
| `lan` (comprobación) | 71,5 / 82,9 / 83,9 | 60,6 / 77,7 / 96,7 | 0 % | 57,6 | 107 | 112 |

Las metas quedan igual que arriba. Otras tres de `software` con la versión intermedia dieron p50 de 63 a 71 y p95 de 83 a 84.

En `software`, la mediana sale de 1 a 8 ms peor que en las tres ejecuciones de arriba, y el p95 de cualquier instante de 3 a 6. Estas empezaron con un keyframe mayor (145 KB en vez de unos 92) y con más búfer en WebView2 (12 a 14 ms en vez de 9). Pruebas con el control anterior y un keyframe así también llegaron a 68 ms, por lo que puede venir de lo que había en pantalla. No está demostrado.

### Procesador del hilo de red

Porcentaje de un núcleo, en release y por 127.0.0.1. Entre paréntesis, las imágenes que llegaron.

| Caso | Antes (`92f1b54`) | Ahora |
|---|---|---|
| 0,6 Mbps | 2,1 % (891 de 901) | 1,8 % (900 de 901) |
| 10 Mbps | 3,1 % (336 de 901) | 7,2 % (898 de 901) |
| 20 Mbps | 3,7 % (146 de 901) | 9,5 % (897 de 901) |
| Avalanchas de paquetes falsos | 97 a 100 % | 100 % |

A 20 Mbps queda lejos del 25 %. Durante una avalancha ocupa un núcleo entero, igual que antes de esta tarea, y el vídeo sigue.

## Tarea 8c: la pantalla real en la sesión del cliente (26 de diciembre de 2026)

**Veredicto: el retraso y la fluidez no cambian más de lo que varía una ejecución de otra.** La sonda ya no tiene su propio bucle: mide el mismo que usa el producto (`nx_agent::Screen`). El p95 de `lan` es de 83 ms (meta: 100) con 57 fps (meta: 55) y el de `internet`, de 132 a 137 ms (meta: 140). Antes del cambio, en las mismas condiciones, eran 83 ms y de 127 a 137.

### Condiciones

- El mismo equipo de arriba, sin nadie usándolo, con el procesador casi siempre al 1 o 2 % antes de cada ejecución. Release, 200 muestras por ejecución, de a una y alternando "antes" (`c5b0eae`) y "después". En las tres últimas rondas se empezó por "después".
- **Monitor principal a 1920 × 1080 y 59,94 Hz**, y un segundo a 1280 × 720 y 60 Hz. Más arriba, el equipo de la Tarea 5 dice que el monitor estaba a 1280 × 720. Windows, consultado con `Win32_VideoController`, solo nombra el segundo, así que puede que aquella línea lo tomara por el principal. No se pudo comprobar. Aquí se midió con lo que ve la captura.

### Antes y después

En ms. Las cifras de `internet` y `software` dependen de cuánto guarda WebView2, que va en la última columna.

| Ejecución | Clics p50 / p95 / máx. | Cualquier instante p50 / p95 / máx. | Tiempo con más de 250 ms | fps | Parada | Keyframe (KB) | Etapa de WebView2, p50 |
|---|---|---|---|---|---|---|---|
| `lan` antes 1 | 72,3 / 83,0 / 94,9 | 61,0 / 78,4 / 97,3 | 0 % | 57,6 | 166 | 146 | 20,9 |
| `lan` antes 2 | 68,9 / 82,9 / 83,9 | 58,8 / 76,2 / 95,8 | 0 % | 57,1 | 95 | 143 | 18,6 |
| `lan` antes 3 | 71,7 / 82,9 / 97,5 | 61,4 / 78,6 / 96,4 | 0 % | 57,8 | 91 | 146 | 21,9 |
| `lan` después 1 | 69,4 / 83,0 / 91,8 | 59,0 / 77,2 / 96,0 | 0 % | 56,8 | 90 | 147 | 19,1 |
| `lan` después 2 | 71,1 / 83,0 / 94,5 | 59,5 / 77,4 / 97,3 | 0 % | 57,0 | 92 | 145 | 20,0 |
| `lan` después 3 | 71,0 / 82,9 / 99,5 | 59,8 / 77,5 / 96,9 | 0 % | 57,4 | 92 | 145 | 20,5 |
| `internet` antes 1 | 117,9 / 137,1 / 139,4 | 88,9 / 105,0 / 121,7 | 0 % | 59,7 | 75 | 127 | 29,0 |
| `internet` antes 2 | 112,9 / 126,7 / 138,7 | 81,1 / 97,5 / 117,3 | 0 % | 57,4 | 58 | 155 | 20,8 |
| `internet` antes 3 | 113,5 / 134,4 / 138,1 | 85,4 / 102,7 / 120,7 | 0 % | 57,7 | 65 | 141 | 26,2 |
| `internet` antes 4 | 116,5 / 136,0 / 138,0 | 87,4 / 104,7 / 127,3 | 0 % | 57,3 | 76 | 135 | 26,4 |
| `internet` antes 5 | 117,5 / 136,7 / 138,5 | 88,1 / 105,2 / 124,7 | 0 % | 57,5 | 76 | 133 | 27,8 |
| `internet` después 1 | 114,7 / 135,2 / 137,9 | 85,2 / 101,4 / 120,3 | 0 % | 57,7 | 78 | 136 | 24,5 |
| `internet` después 2 | 124,8 / 137,0 / 145,4 | 92,2 / 108,2 / 123,9 | 0 % | 59,8 | 67 | 137 | 32,5 |
| `internet` después 3 | 115,7 / 134,7 / 138,6 | 85,4 / 102,7 / 123,1 | 0 % | 57,5 | 80 | 135 | 24,3 |
| `internet` después 4 | 119,2 / 136,9 / 138,2 | 89,0 / 105,0 / 121,8 | 0 % | 59,5 | 76 | 151 | 29,1 |
| `internet` después 5 | 114,1 / 131,7 / 138,8 | 84,6 / 101,6 / 121,8 | 0 % | 57,7 | 65 | 134 | 24,2 |
| `loss` antes 1 | 120,3 / 178,8 / 743,1 | 86,4 / 131,0 / 253,2 | 0,01 % | 43,1 | 125 | 54 | 21,5 |
| `loss` antes 2 | 118,2 / 188,0 / 697,6 | 87,0 / 142,0 / 660,2 | 0,97 % | 42,2 | 124 | 54, 155 | 21,5 |
| `loss` antes 3 | 119,1 / 189,2 / 595,4 | 85,0 / 127,8 / 343,4 | 0,24 % | 42,1 | 124 | 54 | 20,1 |
| `loss` antes 4 | 121,5 / 246,5 / 630,6 | 89,3 / 136,0 / 348,1 | 0,21 % | 43,0 | 123 | 54 | 23,9 |
| `loss` antes 5 | 125,4 / 213,4 / 677,5 | 91,0 / 136,4 / 263,2 | 0,08 % | 43,8 | 124 | 54 | 24,3 |
| `loss` después 1 | 118,4 / 188,8 / 556,0 | 86,4 / 138,2 / 400,5 | 0,59 % | 42,1 | 125 | 54, 155 | 20,6 |
| `loss` después 2 | 119,0 / 233,2 / 1361,5 | 87,2 / 146,3 / 332,3 | 0,23 % | 42,2 | 125 | 54 | 22,5 |
| `loss` después 3 | 117,1 / 233,2 / 668,4 | 87,0 / 144,8 / 261,6 | 0,04 % | 40,7 | 126 | 54 | 20,2 |
| `loss` después 4 | 118,1 / 171,7 / 574,7 | 86,5 / 127,6 / 341,5 | 0,21 % | 41,8 | 124 | 54 | 21,1 |
| `loss` después 5 | 127,4 / 166,8 / 585,0 | 94,4 / 124,8 / 330,9 | 0,18 % | 47,1 | 124 | 54 | 27,8 |
| `software` antes 1 | 63,4 / 81,7 / 83,7 | 55,3 / 72,6 / 89,9 | 0 % | 57,8 | 114 | 93 | 21,0 |
| `software` antes 2 | 61,7 / 82,8 / 86,8 | 56,1 / 73,9 / 89,9 | 0 % | 58,0 | 117 | 93 | 22,1 |
| `software` antes 3 | 73,1 / 93,8 / 100,1 | 64,9 / 82,4 / 100,7 | 0 % | 57,2 | 172 | 142 | 31,0 |
| `software` antes 4 | 63,9 / 82,9 / 84,1 | 55,7 / 73,3 / 91,0 | 0 % | 57,1 | 137 | 93 | 21,4 |
| `software` antes 5 | 65,4 / 82,4 / 100,0 | 55,9 / 73,6 / 91,0 | 0 % | 56,9 | 124 | 159 | 21,5 |
| `software` después 1 | 64,4 / 82,9 / 83,9 | 55,9 / 73,4 / 91,4 | 0 % | 57,3 | 141 | 93 | 21,1 |
| `software` después 2 | 73,1 / 84,3 / 100,2 | 64,0 / 81,6 / 100,7 | 0 % | 57,3 | 136 | 142 | 29,1 |
| `software` después 3 | 72,9 / 87,3 / 99,6 | 63,7 / 81,6 / 101,7 | 0 % | 57,1 | 132 | 142 | 28,3 |
| `software` después 4 | 62,4 / 81,5 / 83,8 | 54,3 / 72,1 / 90,3 | 0 % | 57,3 | 133 | 93 | 20,5 |
| `software` después 5 | 72,3 / 84,0 / 99,2 | 61,8 / 79,6 / 98,0 | 0 % | 56,9 | 137 | 141 | 27,5 |

Con dos rondas, `software` y `loss` parecían algo peores, así que se hicieron tres más de esos perfiles y de `internet`:

- **`software` tiene dos modos, y los dos salen antes y después**: p50 de unos 62 a 65 ms, o de unos 72 a 73. Casi toda la diferencia está en la etapa de WebView2 (de 21 a 22 ms, o de 28 a 31); captura y codificación son iguales. El lento salió 1 vez de 5 antes y 3 de 5 después, que con tan pocas ejecuciones no dice nada. Suele venir con un primer keyframe de 142 KB en vez de 93, según lo que hubiera en pantalla al empezar. La Tarea 5b ya vio algo parecido con el bucle anterior.
- **`loss`** varía mucho de una vez a otra: su p95 va de 179 a 247 ms antes y de 167 a 233 después, con medias de 203 y 199.
- **`internet`** sale hoy de 127 a 137 ms también con el código de antes, cuando la Tarea 5b midió de 121 a 129. No es por este cambio. La causa no se buscó. Queda poco margen hasta los 140.

Tras la revisión cambió el bucle (abajo se explica qué), así que se midió de nuevo, alternando, `2333797` ("antes") contra la versión corregida. Sigue igual:

| Ejecución | Clics p50 / p95 / máx. | Cualquier instante p50 / p95 / máx. | Tiempo con más de 250 ms | fps | Parada | Keyframe (KB) | Etapa de WebView2, p50 |
|---|---|---|---|---|---|---|---|
| `lan` antes 1 | 71,0 / 83,0 / 83,8 | 60,2 / 77,9 / 95,8 | 0 % | 57,3 | 97 | 151 | 20,6 |
| `lan` antes 2 | 68,9 / 81,9 / 83,7 | 58,6 / 76,8 / 95,3 | 0 % | 57,1 | 97 | 147 | 19,1 |
| `lan` después 1 | 70,4 / 83,0 / 83,8 | 60,2 / 77,7 / 95,9 | 0 % | 57,6 | 95 | 152 | 20,0 |
| `lan` después 2 | 68,5 / 83,0 / 83,8 | 58,1 / 75,9 / 94,9 | 0 % | 57,0 | 100 | 149 | 17,8 |
| `internet` antes 1 | 114,2 / 134,4 / 138,6 | 86,8 / 103,2 / 122,5 | 0 % | 57,7 | 74 | 174 | 26,8 |
| `internet` antes 2 | 119,2 / 134,7 / 138,9 | 88,6 / 105,4 / 125,1 | 0 % | 57,9 | 80 | 140 | 27,9 |
| `internet` después 1 | 112,5 / 132,8 / 138,3 | 83,0 / 100,1 / 119,9 | 0 % | 56,3 | 74 | 174 | 22,7 |
| `internet` después 2 | 116,5 / 135,7 / 139,1 | 87,4 / 103,1 / 120,3 | 0 % | 59,7 | 62 | 173 | 27,7 |

### La pantalla quieta

Una pantalla llena de texto, a 1080p y 10 Mbps, con los codificadores reales y una conexión simulada de 12,5 Mbps. Tres ejecuciones de cada uno, casi idénticas:

| | Hardware | Software |
|---|---|---|
| Primera imagen | 17 dB, 189 KB | 22 dB, 270 KB |
| Nítida (38 dB por hardware, 34 por software) | a los 1,17 s | a los 0,95 o 0,96 s |
| Última imagen enviada | a los 1,17 s, con 38 dB | a los 1,17 s, con 36 dB |
| Imágenes hasta parar | 54 | 59 |

La primera versión limitaba las repeticiones por tiempo, y en una red lenta, o que se frenaba, la pantalla podía quedar borrosa para siempre. Ahora las limita lo que de verdad se envió: hasta 30 veces lo que ocupó el cambio, con un máximo de 20 Mbit. Además hay un tope de 5 minutos para una pantalla entera, y menos para un cambio menor. La misma pantalla de texto, con la conexión simulada. La nitidez es la de la última imagen; los KB y el tiempo se cuentan desde el último cambio, y después no se envía nada más:

| Capacidad de la red | Hardware, antes | Hardware, ahora | Software, antes | Software, ahora |
|---|---|---|---|---|
| Página nueva a 12,5 Mbps; la red baja a 0,4 durante 2,5 s y vuelve | 19,5 dB | 38,2 dB, 1010 KB, 3,5 s | 22,7 dB | 36,2 dB, 1080 KB, 4,0 s |
| 4 Mbps, y 1 desde los 0,8 s | 22,8 dB | 36,4 dB, 1558 KB, 22,0 s | 23,3 dB | 35,7 dB, 1277 KB, 15,0 s |
| 12,5 Mbps, y 2 desde los 0,6 s | 26,6 dB | 37,3 dB, 1336 KB, 7,6 s | 28,5 dB | 36,4 dB, 1078 KB, 5,3 s |
| Texto que se desplaza durante 1 s, a 5 Mbps | 27,5 a 28,4 dB | 36,7 dB, 1585 KB, 5,5 s | 35,5 dB | 35,5 dB, 1314 KB, 3,3 s |
| 12,5 Mbps constantes | 38 dB | 38 dB, 1217 KB, 1,28 s | 36 dB | 36 dB, 1063 KB, 1,15 s |
| 5 Mbps | sin medir | 36,8 dB, 1436 KB, 4,3 s | sin medir | 35,7 dB, 1220 KB, 3,1 s |
| 2 Mbps | 32,5 dB | 36,5 dB, 1600 KB, 12,1 s | 35,6 dB | 35,6 dB, 1249 KB, 7,7 s |
| 1 Mbps | 30,6 dB | 36,5 dB, 1647 KB, 24,9 s | 35,7 dB | 35,7 dB, 1275 KB, 15,9 s |
| 0,5 Mbps | sin medir | 36,4 dB, 1676 KB, 50,3 s | sin medir | 35,6 dB, 1282 KB, 27,8 s |
| 0,375 Mbps, con la que el codificador ya está en su mínimo de 300 kbps | sin medir | 36,5 dB, 1701 KB, 67,9 s | sin medir | 35,7 dB, 1287 KB, 35,9 s |

Los "antes" son los de la revisión del código, con el mismo método, menos los de 12,5 Mbps, que son los de la tabla anterior. Aquella conexión simulada daba a las imágenes toda su capacidad; esta, el 85 %, como la de verdad, y por eso tarda algo más con las mismas imágenes. Por hardware tarda más porque el codificador de AMD, con la pantalla quieta, solo usa unos dos tercios de lo que se le permite. Con menos de 0,375 Mbps no hay ninguna medida válida.

**Un cursor de texto que parpadea**: 19 cambios de 32 píxeles, uno cada 500 ms, sobre una pantalla ya nítida. Son las imágenes y los KB de los 19 juntos, y la nitidez al final:

| Capacidad de la red | Hardware | Software |
|---|---|---|
| 12,5 Mbps | 24 imágenes, 410 KB, 43,6 dB | 19 imágenes, 4 KB, 36,4 dB |
| 5 Mbps | 32 imágenes, 250 KB, 39,6 dB | 19 imágenes, 4 KB, 35,7 dB |
| 2,5 Mbps | 34 imágenes, 135 KB, 38,3 dB | 19 imágenes, 4 KB, 35,7 dB |
| 1 Mbps | 47 imágenes, 65 KB, 37,2 dB | 19 imágenes, 4 KB, 35,7 dB |

Antes, por hardware, eran 24, 28, 90 y 233 imágenes. Cada parpadeo cuesta de 21 KB a 12,5 Mbps a 3,5 KB a 1 Mbps. Es probable que el codificador de AMD gaste en el resto de la imagen los bits que le sobran, pero no se comprobó.

**Un cursor del mouse animado**, con una forma nueva cada 50 ms, por una conexión de 1 Mbps en una sesión entera y con imágenes simuladas de 1500 bytes. Las formas usan ahora como mucho un décimo del bitrate, y solo espera la última:

| Imágenes por segundo | Antes | Ahora |
|---|---|---|
| Sin cursor animado | 61 / 61 | 59 |
| Formas de 32 × 32 | 12,7 / 14,5 | 47 |
| Formas de 48 × 48 | 11,0 / 12,8 | 33 |

Antes, con las de 48 × 48, la última posición llegaba 5,9 s tarde; ahora no se retrasa. Con imágenes que se ajustan al bitrate, como hace el codificador, son 57 por segundo, y a 3 Mbps, 59. Cada forma de 48 × 48 ocupa la conexión unos 99 ms a 1 Mbps (viaja en base64, un tercio más que sus píxeles), y mientras dura la animación la estimación de la red baja de unos 840 kbps a entre 300 y 600.

En una sesión entera, con el servidor y un técnico de prueba por 127.0.0.1 y una ventana propia con texto sobre toda la pantalla, la última imagen salió a los 2,6 s de conectar. Tarda más porque empieza a 3,2 Mbps y no a 10.

### Procesador del lado del cliente

Porcentaje de un núcleo, de los 16 que tiene, en cinco ejecuciones de 8 s, salvo la última fila, que tiene dos. Incluye captura, codificación, conexión, sesión y servidor de prueba. No incluye al técnico ni a lo que pinta la ventana.

| Pantalla | Procesador | Imágenes por segundo | Mbps |
|---|---|---|---|
| Quieta, ya nítida | 5,1 / 7,8 / 7,0 / 6,8 / 6,6 % | 0 | 0 |
| Película con ruido a 30 por segundo, en el 44 % de la pantalla | 19,9 / 16,8 / 18,9 / 18,2 / 18,7 % | 28,5 a 28,6 | 9,4 |
| La misma a 60 | 28,5 / 31,1 / 26,4 / 28,5 / 29,1 % | 54,7 a 55,1 | 18,2 a 18,3 |
| El escritorio de esta PC, sin tapar | 7,0 / 6,4 % | 12,5 a 12,7 | 0,8 |

Con la pantalla quieta no se codifica ni se envía nada, solo se mira cada 1 ms si hay cambios. Esa parte sola, con otra pantalla, había dado de 3,5 a 4,9 % en la Tarea 5.

### Qué no muestran estas cifras

- Todo es por hardware de AMD en una sola PC, con las dos partes en ella. No hay medidas con Intel ni NVIDIA, ni con una red real.
- La sonda siempre codifica a 1920 × 1080 y tiene una ventana en movimiento. No mide pantallas de otro tamaño, ni el retraso del primer cambio tras un rato de quietud.
- El uso del procesador no incluye el de la placa de video, ni se midió con el codificador de Windows.
- El escritorio de esta PC nunca está quieto: otro programa cambia un cuadro de 10 × 10 píxeles unas 11 veces por segundo. Por eso la pantalla quieta se midió tapándolo. Sin taparlo nunca se deja de enviar (última fila de la tabla).

## Tarea 10: calidad según la red y cursor (26 y 27 de diciembre de 2026)

**Veredicto: el retraso de los clics no empeora más de un 10 % en ningún perfil (p50 y p95), y en una red lenta lo que se mueve sin parar deja de ser una serie de fotos.** Tampoco alarga los peores momentos con pérdidas (`loss`): está debajo de la tabla. El p95 de `lan` es de 82 a 83 ms (meta: 100) con 57 fps (meta: 55) y el de `internet`, de 122 a 135 (meta: 140). Con 1 Mbps, un texto que se desplaza pasa de unas 2 imágenes por segundo a entre 6 y 8. Dos metas no se cumplen siempre: a 1 Mbps el tamaño menor tarda de 0,9 a 1,8 s en llegar (meta: 1 s), y por hardware, con una película con ruido, el cambio deja hasta 361 ms entre dos imágenes (meta: 300).

### Condiciones

- El mismo equipo y monitor de la Tarea 8c. Release, 200 muestras por ejecución, de a una y alternando "antes" (`92b5c08`) y "después". Con el procesador casi siempre al 1 o 2 % antes de cada ejecución, y sin nadie usando el equipo salvo en tres, en las que alguien lo tocó mientras medía: `internet` después 2, `software` antes 2 y `slow` después 1.
- La sonda tiene un perfil más, `slow`: una red simulada de 1,5 Mbps y 40 ms. Se puso también en el "antes".
- `loss` y `slow` "después" son del código final, tres ejecuciones de cada uno, medidas aparte y alternando con el código que limitaba las imágenes por segundo (`4de621b`), que está más abajo. Los otros tres perfiles se midieron con ese código: su estimación queda en 6 Mbps o más casi todo el tiempo, y ahí no había límite. `lan` se repitió una vez con el código final: p95 de 82,9 ms con 57,2 fps.

### Antes y después

| Ejecución | Clics p50 / p95 / máx. | Cualquier instante p50 / p95 / máx. | Tiempo con más de 250 ms | fps | Parada | Menor estimación (Mbps) | Keyframe (KB) | Etapa de WebView2, p50 |
|---|---|---|---|---|---|---|---|---|
| `lan` antes 1 | 70,9 / 83,0 / 88,3 | 59,5 / 76,7 / 97,1 | 0 % | 57,3 | 75 | 4,00 | 117 | 20,4 |
| `lan` antes 2 | 71,7 / 82,9 / 83,9 | 59,2 / 76,5 / 93,7 | 0 % | 57,2 | 68 | 4,00 | 116 | 19,3 |
| `lan` antes 3 | 72,5 / 83,3 / 100,4 | 62,3 / 79,0 / 97,3 | 0 % | 57,8 | 104 | 4,00 | 149 | 23,1 |
| `lan` antes 4 | 75,6 / 96,6 / 100,3 | 67,1 / 84,2 / 101,4 | 0 % | 57,9 | 100 | 4,00 | 153 | 27,9 |
| `lan` después 1 | 70,8 / 82,9 / 92,2 | 60,0 / 77,1 / 95,4 | 0 % | 57,5 | 73 | 6,22 | 117 | 20,1 |
| `lan` después 2 | 70,8 / 82,1 / 83,5 | 58,6 / 75,6 / 94,9 | 0 % | 56,9 | 70 | 6,30 | 116 | 18,9 |
| `lan` después 3 | 73,2 / 83,1 / 83,9 | 61,6 / 78,4 / 95,5 | 0 % | 57,6 | 98 | 6,30 | 153 | 22,5 |
| `lan` después 4 | 70,6 / 83,1 / 83,9 | 59,0 / 76,1 / 95,9 | 0 % | 57,4 | 100 | 6,22 | 151 | 18,5 |
| `internet` antes 1 | 115,6 / 130,2 / 136,4 | 83,2 / 99,5 / 118,4 | 0 % | 57,4 | 67 | 4,00 | 117 | 22,3 |
| `internet` antes 2 | 118,2 / 135,1 / 139,1 | 87,2 / 103,3 / 119,5 | 0 % | 59,7 | 46 | 4,00 | 116 | 27,6 |
| `internet` antes 3 | 128,8 / 136,4 / 138,7 | 88,3 / 102,7 / 114,2 | 0 % | 59,2 | 77 | 4,00 | 139 | 29,8 |
| `internet` antes 4 | 114,3 / 134,2 / 138,0 | 84,1 / 101,7 / 123,4 | 0 % | 58,0 | 69 | 4,00 | 146 | 24,2 |
| `internet` después 1 | 115,6 / 135,3 / 152,2 | 86,3 / 102,4 / 119,2 | 0 % | 59,6 | 56 | 7,07 | 92 | 25,7 |
| `internet` después 2 | 109,2 / 122,0 / 139,5 | 79,1 / 95,7 / 115,5 | 0 % | 57,1 | 63 | 6,95 | 116 | 18,6 |
| `internet` después 3 | 113,5 / 128,1 / 136,7 | 81,8 / 97,9 / 117,4 | 0 % | 57,8 | 57 | 7,07 | 93 | 21,3 |
| `internet` después 4 | 111,9 / 121,7 / 137,6 | 80,3 / 96,5 / 113,0 | 0 % | 57,1 | 54 | 7,06 | 93 | 20,4 |
| `loss` antes 1 | 117,8 / 169,2 / 649,5 | 84,7 / 132,3 / 247,8 | 0 % | 42,8 | 123 | 3,47 | 53 | 20,3 |
| `loss` antes 2 | 116,4 / 164,3 / 642,4 | 85,0 / 127,2 / 343,4 | 0,2 % | 44,5 | 122 | 4,00 | 53 | 21,7 |
| `loss` antes 3 | 122,8 / 239,0 / 605,5 | 87,5 / 149,4 / 343,6 | 0,2 % | 39,4 | 123 | 4,00 | 55 | 20,2 |
| `loss` antes 4 | 121,2 / 218,8 / 820,3 | 89,0 / 148,3 / 250,7 | 0 % | 41,3 | 123 | 4,00 | 55 | 21,6 |
| `loss` después 1 | 116,3 / 196,6 / 696,0 | 86,3 / 142,9 / 427,9 | 0,9 % | 41,0 | 123 | 4,20 | 53, 131 | 19,9 |
| `loss` después 2 | 120,1 / 175,7 / 640,1 | 86,6 / 136,0 / 685,2 | 0,9 % | 42,4 | 124 | 4,20 | 53, 133 | 20,4 |
| `loss` después 3 | 119,9 / 259,5 / 969,5 | 86,8 / 160,1 / 557,1 | 1,3 % | 40,9 | 125 | 4,20 | 53, 132, 132 | 20,8 |
| `software` antes 1 | 63,0 / 80,8 / 83,9 | 54,5 / 71,7 / 89,6 | 0 % | 57,3 | 133 | 4,00 | 96 | 20,4 |
| `software` antes 2 | 66,1 / 82,9 / 92,6 | 56,3 / 75,5 / 93,2 | 0 % | 56,4 | 148 | 4,00 | 97 | 21,7 |
| `software` antes 3 | 65,2 / 82,8 / 83,6 | 56,2 / 73,5 / 92,1 | 0 % | 57,8 | 134 | 4,00 | 94 | 21,7 |
| `software` antes 4 | 66,0 / 81,8 / 84,2 | 56,8 / 74,6 / 93,0 | 0 % | 57,7 | 142 | 4,00 | 94 | 22,9 |
| `software` después 1 | 62,6 / 82,1 / 83,8 | 54,3 / 71,4 / 89,9 | 0 % | 57,1 | 133 | 6,30 | 96 | 20,2 |
| `software` después 2 | 66,1 / 82,8 / 92,3 | 55,6 / 73,5 / 100,1 | 0 % | 57,4 | 164 | 5,83 | 93 | 20,3 |
| `software` después 3 | 62,5 / 82,6 / 83,7 | 53,4 / 70,9 / 89,4 | 0 % | 56,8 | 132 | 6,14 | 93 | 19,9 |
| `software` después 4 | 62,9 / 80,9 / 92,9 | 55,6 / 73,7 / 93,9 | 0 % | 57,7 | 131 | 6,30 | 94 | 20,4 |
| `slow` antes 1 | 302,5 / 336,1 / 368,1 | 247,3 / 279,5 / 336,9 | 41,9 % | 44,8 | 314 | 1,08 | 55 | 153,9 |
| `slow` antes 2 | 299,7 / 333,9 / 355,1 | 247,6 / 279,3 / 355,7 | 43,2 % | 45,3 | 293 | 0,45 | 55 | 155,0 |
| `slow` antes 3 | 290,9 / 331,2 / 422,3 | 233,6 / 269,4 / 389,1 | 17,4 % | 47,0 | 289 | 0,22 | 55 | 139,0 |
| `slow` antes 4 | 346,5 / 385,5 / 414,6 | 290,2 / 323,1 / 397,2 | 93,1 % | 47,2 | 512 | 0,23 | 55 | 193,2 |
| `slow` después 1 | 301,2 / 344,3 / 390,6 | 248,3 / 295,2 / 401,0 | 47 % | 46,2 | 518 | 0,21 | 53 | 157,3 |
| `slow` después 2 | 288,8 / 341,5 / 384,4 | 234,3 / 280,5 / 395,8 | 25,5 % | 46,2 | 269 | 0,18 | 53 | 143,7 |
| `slow` después 3 | 312,3 / 350,0 / 376,5 | 254,7 / 289,1 / 348,4 | 60,5 % | 47,9 | 278 | 0,24 | 53 | 164,0 |

En ms. Los promedios de los p95 de los clics: `lan`, de 86 a 83; `internet`, de 134 a 127; `loss`, de 198 a 211; `software`, de 82 a 82; `slow`, de 347 a 345. El de `loss` cambia mucho de una ejecución a otra, de 155 a 280 entre todas las que se hicieron con un código u otro: con 200 clics y un 5 % de paquetes perdidos, cae justo en el borde de los que tocan una pérdida. Las dos primeras ejecuciones de "después" de `lan`, `internet` y `software` son de antes de otra corrección, que solo afecta a redes de menos de 3 Mbps.

**En `loss` la tabla parece peor, y no lo es.** El tiempo con más de 250 ms pasa en ella de entre 0 y 0,2 % a entre 0,9 y 1,3 %, y el peor instante, de 248 a 344 ms a 428 a 685. Pero los dos lados son de sesiones distintas, y entre sesiones cambia mucho. Repetido alternando las dos versiones, 12 ejecuciones de `92b5c08` y 12 de `b399093`, sin nadie en el equipo (27 de diciembre, desde las 19:05). Promedios:

| `loss` | Clics p50 / p95 | Cualquier instante p95 / máx. | Tiempo con más de 250 ms | fps |
|---|---|---|---|---|
| Antes | 118,6 / 202,8 | 136,0 / 341,8 | 0,35 % | 44,2 |
| Después | 119,1 / 195,9 | 130,0 / 292,5 | 0,15 % | 44,9 |

De una ejecución a otra, el p95 de los clics va de 168 a 262 ms antes y de 154 a 269 después, y el tiempo con más de 250 ms, de 0,01 a 1,02 % y de 0 a 0,68 %.

Con límite de imágenes por segundo y sin él, alternando. "Sin límite" junta el código final con los dos pasos anteriores, que solo cambian lo que cuentan los mensajes y en la sonda casi no hay. Promedios:

| | Ejecuciones | Clics p50 / p95 | Cualquier instante p50 / p95 | fps |
|---|---|---|---|---|
| `slow` con límite de 15 | 13 | 298 / 334 | 244 / 280 | 15,0 |
| `slow` sin límite | 13 | 305 / 343 | 251 / 287 | 47,4 |
| `loss` con límite de 30 | 13 | 127 / 190 | 94 / 138 | 32,6 |
| `loss` sin límite | 17 | 117 / 196 | 85 / 130 | 45,3 |

- **`slow`**: con el triple de imágenes el retraso sube de 7 a 9 ms, mucho menos de lo que varía de una ejecución a otra (el p50 va de 272 a 352 ms). Casi todo es la espera de la red y de WebView2.
- **`loss`**: tras una pérdida la estimación se queda a menudo cerca de 4,2 Mbps decenas de segundos, también antes de esta tarea. Con el límite eso eran muchas veces 26 o 27 imágenes por segundo, y unos 10 ms más en el p50.

### Qué hace ahora con cada red

| Estimación | Tamaño de lo que se mueve sin parar y no cabe |
|---|---|
| 3 Mbps o más | entero |
| de 1,5 a 3 | 0,75 de cada lado |
| menos de 1,5 | 0,5 de cada lado |

Baja al momento y sube tras 5 s seguidos. Hasta la primera medida todo va entero: los 4 Mbps de los que parte el transporte son una suposición.

**No hay límite de imágenes por segundo.** Hubo uno, de 30 por debajo de 6 Mbps y de 15 por debajo de 1,5, y se quitó porque no ayudaba a nada de lo que no cabe: eso ya lo limita la conexión, porque nunca espera más de una imagen. Medido con los codificadores reales y los mismos tamaños de imagen, de 3 a 10 ejecuciones de cada caso:

| Contenido y red | Con el límite: imágenes por segundo; retraso p50 / p95 (ms) | Siempre a 60 |
|---|---|---|
| Texto que se desplaza, 2,5 Mbps, hardware | 7 de 10: de 11,9 a 15,9; de 156 a 165 / de 207 a 211<br>3 de 10: 30,0; de 48 a 55 / de 63 a 73 | 1 de 10: 11,9; 167 / 210<br>9 de 10: de 50,6 a 53,5; de 66 a 70 / de 77 a 80 |
| Texto que se desplaza, 1 Mbps, hardware | de 6,5 a 6,9; de 264 a 280 / de 436 a 475 | igual |
| Lo mismo por software, 2,5 y 1 Mbps | 13,0; 155 / 190 y 8,3; 218 / 312 | igual |
| Película con ruido, 2,5 Mbps | de 15,9 a 16,3; 133 / 161 (software: 14,1; 145 / 176) | igual |
| Película con ruido, 1 Mbps | 11,9; 162 / 200 (software: 10,5; 185 / 229) | igual (hardware: 12,3) |
| Película suave, que cabe, 1 Mbps, hardware | 15,2; de 76 a 88 / de 106 a 117 | 30,0; 50 / 65 |
| Lo mismo por software | 15,2; de 92 a 100 / de 121 a 129 | 30,0; 56 / 71 |

El mayor hueco entre dos imágenes tampoco cambia. Por software el límite de 30 nunca se puso: el p50 de los clics empeoraba entre un 18 y un 34 %.

### Imágenes más pequeñas

Con los codificadores reales a 1080p y una conexión simulada, 4 s de movimiento, tres ejecuciones de cada caso y alternando "siempre entero" con lo que se hace ahora. "Retraso" es desde que cambia la pantalla hasta que la imagen ha salido entera por la conexión, p50 / p95. La nitidez es solo la de la zona que se mueve, ampliada a su tamaño.

| Contenido y red | Siempre entero: imágenes por segundo; retraso (ms); nitidez | Ahora | Mayor hueco entre dos imágenes: siempre entero, ahora |
|---|---|---|---|
| Texto que se desplaza, 2,5 Mbps, hardware | de 4,7 a 5,1; de 338 a 383 / 497; 15 dB | de 51,3 a 52,4; 68 / 79; 13,5 dB (no siempre: ver abajo) | 266 y 266 ms |
| Lo mismo por software | de 4,3 a 4,7; de 374 a 382 / 490; 14,8 dB | 13,0; 155 / 190; 13,2 dB | 267 y 288 ms |
| Texto que se desplaza, 1 Mbps, hardware | 2,2; de 760 a 820 / 1218; 15,3 dB | 6,5; 277 / 474; 12,6 dB | 639 y 614 ms |
| Lo mismo por software | 1,8; 900 / 1165; 14,8 dB | 8,3; 219 / 313; 12,5 dB | 705 y 705 ms |
| Película con ruido, 2,5 Mbps, hardware | 12,7; 158 / 195; 21,6 dB | de 15,9 a 16,3; 134 / 161; 18,6 dB | 80 y **361 ms** |
| Lo mismo por software | 11,9; 167 / 204; 21,5 dB | 14,1; 145 / 178; 19,3 dB | 85 y 214 ms |
| Película con ruido, 1 Mbps, hardware | 5,1; 336 / 424; 21,6 dB | de 11,9 a 12,3; 163 / 200; 18,8 dB | 199 y **341 ms** |
| Lo mismo por software | 4,7; 355 / 450; 21,5 dB | 10,5; 186 / 229; 19,2 dB | 212 y 211 ms |
| Película suave, 2,5 Mbps | 30,0; 42 / 57 (software: 51 / 67) | igual: cabe, y su tamaño no cambia | igual |
| Película suave, 1 Mbps | 30,0; 51 / 66 (software: 57 / 73) | igual | igual |

A 1 Mbps salen de 2 a 5 veces más imágenes, con más o menos la mitad de retraso, o menos. A 2,5 Mbps, por software, tres veces más con un texto que se desplaza. Con la película con ruido la ganancia es menor: un 18 % más de imágenes por software y de un 25 a un 28 % por hardware.

**Por hardware, un texto que se desplaza a 2,5 Mbps tiene dos comportamientos**, sin que se sepa qué elige uno u otro. Unas veces el codificador hace imágenes baratas, de 5 KB, y salen de 46 a 53 por segundo; otras cada una le cuesta unos 21 KB, y salen 12, con 166 / 211 ms. Fue lo primero en 9 de 14 ejecuciones, entre ellas las tres de la tabla, y en 1 de las 3 que se hicieron tras las correcciones de más abajo. A 2,9 Mbps lo fue en 5 de 5 (de 44 a 60 por segundo), y a 1,6 y 2 Mbps en ninguna de 6 (de 8 a 15). A 2,5 Mbps, aun el caso malo da más del doble de imágenes que el tamaño entero. Dar más bits por imagen cuando hay menos imágenes lo empujaba a ese caso, así que no se hace.

Las imágenes solo se reducen con lo que se mueve sin parar y además no cabe en la red. No se reducen con una película que cabe (no gana imágenes, y el texto de alrededor se ve peor), tampoco si antes se desplazó la página, ni la primera imagen de una sesión, ni una página nueva. Una página nueva saldría antes si fuera más pequeña (a 1 Mbps, 385 ms a 0,75 frente a 733 por hardware, y 320 frente a 782 por software), pero su texto no pasa de 16,7 dB a 0,75 ni de 13,3 a 0,5: no se lee hasta que vuelve a su tamaño.

**El cambio de tamaño**, con un texto que se desplaza más rápido de lo que puede seguir cualquier codificador:

| | 2,5 Mbps, hardware | 2,5 Mbps, software | 1 Mbps, hardware | 1 Mbps, software |
|---|---|---|---|---|
| Primera imagen pequeña, desde que empieza a moverse | de 0,83 a 0,87 s | de 0,77 a 0,86 s | de **1,24** a **1,42 s** | **1,83 s** |
| Abrir el otro codificador, al bajar y al volver | de 220 a 268 y de 226 a 240 ms | de 8 a 11 y 8 ms | de 190 a 237 y de 207 a 227 ms | de 8 a 11 y de 6 a 7 ms |
| Tiempo en que la conexión se queda sin nada que llevar | de 3 a 39 ms | de 27 a 36 ms | de 5 a 131 ms | de 15 a 19 ms |
| Primera imagen entera, desde que se detiene | de 0,54 a 0,60 s | de 0,37 a 0,39 s | de 0,53 a 0,59 s | de 0,39 a 0,40 s |
| Nitidez al final | 36,9 dB | 35,6 dB | 36,4 dB | 35,6 dB |

Cuatro ejecuciones de cada caso; la primera fila por hardware a 1 Mbps, tres con el código final. Una más con la regla que se explica más abajo, con alguien usando el equipo, dio lo mismo, salvo a 1 Mbps por hardware: 1,43 s la primera imagen pequeña y 0,64 s la primera entera.

- El otro codificador se abre mientras la conexión todavía lleva la imagen anterior, y por eso la pausa es menor que lo que tarda en abrirse. Con una película con ruido esa imagen es más pequeña y no lo tapa del todo: por hardware, entre una imagen y la siguiente pasan hasta 341 y 361 ms (346 y 386 en ejecuciones posteriores), más que los 300 de la meta. Para bajarlo haría falta tener el segundo codificador abierto de antemano, y las placas limitan cuántos puede haber.
- **La meta de 1 s no se cumple a 1 Mbps.** Por hardware se cumplía en 2 de 4 ejecuciones (de 0,88 a 1,24 s) hasta que se corrigió lo de las películas que se abren con una página, más abajo. Para saber que algo sigue moviéndose hacen falta dos imágenes enteras, y cada una tarda allí de 0,6 a 0,9 s en salir. Qué partes de la pantalla cambian también decide cuándo empieza, pero solo desde la segunda imagen: tiene que cambiar tanto como en la anterior, y seguir cambiando mientras sale. Para decidirlo antes habría que creerlo ya durante la primera, que puede ser solo una página nueva. A 2 Mbps, por hardware, en 3 de 6 ejecuciones el cambio llegó a los 2 s: mientras tanto salían unas 15 imágenes enteras por segundo, que es donde está el límite para achicarlas.
- Lo que empieza y se detiene no achica las imágenes más de una vez cada 10 s: son dos cambios de codificador, achicar y volver. Los intentos de más abajo son aparte, uno cada 30 s como mucho. En las 70 ejecuciones con movimiento, entre 1 y 2,9 Mbps, lo hizo justo dos veces, y nunca volvió al tamaño entero en mitad del movimiento.

**Si después sigue moviéndose otra cosa**, el resto de la página tiene que volver a leerse. Lo que tarda cada imagen no dice si lo que sigue cabría entero: el codificador gasta el bitrate que tiene, y una película que cabe da imágenes de 11 a 30 ms a los dos tamaños. Se mira qué partes de la pantalla cambian, que Windows lo dice con cada captura. La pantalla se divide en 16 × 8 partes, y se cuentan las que cambiaron en los últimos 0,3 s: si son menos del 90 % de las que cambiaban al achicar, eso ya terminó. En un Edge de verdad, una página que se desplaza cambia siempre el 74,06 % de la pantalla, también con un video dentro, y ese video solo, siempre el 25,14 %.

Un texto que se desplaza de 5 a 7 s, y desde ahí hasta los 22 s una película de 960 × 540 con grano, a 30 por segundo. Desde que el texto se detiene hasta que se abre otra vez el codificador del tamaño entero (por hardware, la primera imagen tarda otros 0,25 s), una ejecución de cada caso:

| | Grano suave: con el código anterior | Ahora | Grano fuerte: con el código anterior | Ahora |
|---|---|---|---|---|
| Hardware, 2,5 Mbps | 0,43 s (en otra medida, con otro grano, no volvía) | 0,30 s | **no volvía** | 0,37 s |
| Software, 2,5 Mbps | **no volvía** | 0,33 s | **no volvía** | 0,33 s |
| Hardware, 1 Mbps | 0,53 s | 0,40 s | **no volvía** | 0,40 s |
| Software, 1 Mbps | **no volvía** | 0,30 s | **no volvía** | 0,30 s |

Salen las mismas imágenes por segundo que con la película sola, que nunca se reduce: 30, y con el grano fuerte a 1 Mbps, 18,4 por hardware y 16,4 por software.

**Tampoco cuenta lo que solo termina de dibujar un cambio grande.** Al abrirse una página con una película, el codificador por hardware hace más nítida la página con la imagen siguiente, que ocupa un tercio de la primera o menos (399 y 132 ms a 2,5 Mbps, 738 y 145 a 1,2). Eso parecía un movimiento de más de 0,3 s, y la película se achicaba al empezar aunque después cada imagen entera tardara de 4 a 65 ms. Pasó en una ejecución de `slow`, de 42. Ahora una imagen que tarda menos de la mitad que la más larga no decide nada: se espera a la siguiente. Una página con una película de 960 × 540, de 320 × 240 o a pantalla completa, a 2,5 y a 1,2 Mbps, 5 a 6 s cada una:

| | Antes | Ahora |
|---|---|---|
| Hardware | se achicaba en 9 de 10 | en ninguna de 10 |
| Software | en 1 de 10 | en 1 de 10: a pantalla completa y 1,2 Mbps, donde cada imagen tarda más de 100 ms |

A 1,2 Mbps y por hardware, tres de esas películas dan menos imágenes por segundo que achicadas: 22,5 y 17 en vez de 30, y 53 en vez de 60. No llegan al límite, que a ese bitrate es de 10 por segundo, y el texto de alrededor queda nítido. El otro costo es esperar una imagen más cuando la segunda de un movimiento muy rápido sale barata, lo que por hardware a 1 Mbps son hasta unos 0,5 s: al empezar, no se distingue de una película a pantalla completa.

Lo mismo con un círculo de carga de 32, 96 o 200 píxeles, 8, 30 o 60 veces por segundo:

| | Con el límite de imágenes por segundo | Mirando solo lo que tarda cada imagen | Ahora |
|---|---|---|---|
| Hardware, 2,5 y 1 Mbps | de 0,50 a 0,60 s | de 0,47 a 0,69 s | de 0,35 a 0,50 s |
| Software, 2,5 Mbps | **no volvía mientras durara** | de 0,56 a 0,93 s | de 0,37 a 0,44 s |
| Software, 1 Mbps | de 1,51 a 1,56 s | de 0,47 a 0,91 s | de 0,35 a 0,50 s |

**Lo que no cabe y sigue** se queda pequeño hasta que termina, salvo por un intento cada tanto. No hay otra forma de saber si algo cabe entero, y lo que dice Windows puede engañar. Por eso equivocarse cuesta poco y no se repite:

- **Un intento a los 30 s** de haberse achicado, aunque parezca que sigue lo mismo. Si las imágenes no son demasiado durante 1 s, cabía y se queda entero. Si lo son, vuelve a achicarse al cabo de 1 s, sin esperar los 10 de arriba, y el siguiente intento es a los 30 s; después a los 60, 120 y 240, y ya siempre a los 240.
- **También es un intento la vuelta porque cambia menos de la pantalla.** Si resulta que tampoco cabía, hasta pasados 30 s solo que nada se mueva vuelve al tamaño entero.
- **Vuelve antes de esos 60, 120 o 240 s**, a los 30, si cambia menos de la pantalla que todo lo que se sabe que no cabe. Es para que una película que sí cabe no pague por la que había antes.
- **Si después de volver cambia al menos el doble** de la pantalla, no es un error sino otro movimiento, y vale la regla de los 10 s. Es el caso de una página con una animación que se desplaza de a ratos.
- **Que nada se mueva durante 0,3 s** borra la cuenta.

Varias películas con ruido, cada una en un sitio de la página, con su propio ritmo y todas a la vez. Codificadores reales, una ejecución de cada caso, de 60 s las dos primeras y de 26 s las otras. "Mientras son pequeñas" es lo que saldría sin ningún intento:

| | Imágenes por segundo | Mientras son pequeñas | Se achica | Intento | Mayor hueco entre dos imágenes: con el intento, sin él |
|---|---|---|---|---|---|
| 2 de 900 × 600 a 15 por segundo, 1 Mbps, hardware | 29,1 | 30,0 | a los 0,43 s | de 30,47 a 31,73 s | **961** y 43 ms |
| 9 de 600 × 340 a 10 por segundo, 1 Mbps, hardware | 58,4 | 60,4 | a los 0,72 s | de 30,73 a 31,79 s | **875** y 127 ms |
| 4 de 900 × 500 a 15 por segundo, 2,5 Mbps, hardware | 50,2 | 50,3 | a los 0,42 s | ninguno en 26 s | 88 ms |
| Las mismas, software | 60,0 | 60,0 | a los 0,65 s | ninguno en 26 s | 34 ms |
| 2 de 900 × 600 a 15 por segundo, 1 Mbps, software | 30,0 | 30,0 | a los 1,10 s | ninguno en 26 s | 42 ms |

Hasta `b399093` se comparaba lo que juntaba cada imagen. Las pequeñas salen más seguido y juntan menos, así que varias cosas en sitios distintos parecían terminar: con películas parecidas, las de los dos primeros casos iban y venían cada 10 s (6,7 y 4,6 imágenes por segundo) y las del tercero y el cuarto no se achicaban nunca (13,3 y 12,9).

**Lo que cuesta un intento que falla**: entre 1,1 y 1,3 s con pocas imágenes a 1 Mbps, y en medio un hueco de hasta 1 s. A 2,5 Mbps solo se vio uno, de cuatro películas y antes de la última corrección: 1,1 s, con un hueco de 577 ms. En la prueba con casos al azar, con una conexión simulada, nunca pasa de 2 s a 2,5 Mbps ni de 3 a 1.

Con la regla de ahora se repitieron también, una vez cada uno:

- La película con grano después del texto, a 2,5 Mbps: el tamaño entero vuelve a los 0,33 s con el grano suave, y con el fuerte a los 0,37 por hardware y 0,33 por software. Siguen saliendo 30 imágenes por segundo.
- El texto que se desplaza, sin cambios: a 2,5 Mbps, por hardware, 12,3 imágenes por segundo y 167 / 210 ms (el caso malo de los dos de arriba), y por software 13,0 y 156 / 191; a 1 Mbps, 6,5 y 274 / 465, y 8,7 y 215 / 311.

**Lo que no hace bien:**

- **Lo que cabe puede quedarse pequeño hasta unos 30 s** si cambia tanto de la pantalla como lo que había antes y no hay 0,3 s de pausa entre los dos: una película a pantalla completa después de algo a pantalla completa, o un programa que siempre dibuja toda su ventana. Vuelve antes si sus imágenes casi no ocupan. Con menos de 3 Mbps puede tardar más: si además tiene alguna imagen pesada suelta, un intento puede no terminar, y después de varios desplazamientos la espera pasa a 60, 120 y 240 s. Es una falla conocida, sin corregir.
- **Una página en Edge con dos animaciones lejos una de otra es uno de esos casos.** Cuando las dos cambian en el mismo cuadro, Edge (Chromium) le dice a Windows un solo rectángulo alrededor de ambas. Con una película de 960 × 540 y un círculo de carga de 160 × 160 en la esquina opuesta, la mitad de las capturas dicen que cambió el 72 % de la pantalla o más, y no el 27 % que suman los dos: casi lo mismo que la página entera al desplazarse, el 74 %. Con un dibujo a 30 por segundo en lugar del círculo pasa pocas veces, porque cada uno suele cambiar en su propio cuadro. Mirado una sola vez.
- **Lo que no cabía y empieza a caber sin cambiar de sitio**, después de varios intentos fallidos, puede tardar hasta 4 minutos en verse entero.
- **Si al volver el codificador tarda más de 1 s en afinar el resto de la página**, con imágenes que son demasiado, puede parecer que lo que sigue no cabe, y la página se queda borrosa hasta el intento de los 30 s. En la conexión simulada pasa a 1 Mbps. Con los codificadores reales eso duró de 0,45 a 0,85 s.
- **Si el codificador ahorra** en la imagen que sigue a cada una grande, un intento puede durar más de esos 2 s. Con la conexión simulada pasó en 37 de 800 casos al azar: la mitad de esos duró más de 4 s, y el más largo, 34. Con los codificadores reales no se vio.

**Lo que se midió antes de hacerlo**, una sola ejecución de cada caso, sirvió para elegir los tamaños:

| Contenido y red | Tamaño | Hardware: imágenes por segundo, retraso (ms), nitidez | Software |
|---|---|---|---|
| Texto que se desplaza, 2,5 Mbps | 1,0 | 5,3; 359 / 500; 15,3 dB | 4,4; 379 / 487; 14,8 dB |
| | 0,75 | 51,3; 68 / 80; 13,5 dB (una sola ejecución, y en el comportamiento bueno) | 13,1; 154 / 189; 13,2 dB |
| Texto que se desplaza, 1 Mbps | 1,0 | 2,2; 821 / 1193; 15,2 dB | 1,8; 898 / 1168; 14,8 dB |
| | 0,5 | 7,1; 249 / 314; 12,6 dB | 9,3; 199 / 245; 12,5 dB |
| Película con ruido en dos tercios, 2,5 Mbps | 1,0 | 12,4; 159 / 195; 21,6 dB | 11,8; 166 / 205; 21,5 dB |
| | 0,75 | 16,0; 134 / 162; 18,6 dB | 14,2; 145 / 176; 19,3 dB |
| Película con ruido en dos tercios, 1 Mbps | 1,0 | 5,1; 338 / 425; 21,6 dB | 4,9; 356 / 451; 21,5 dB |
| | 0,5 | 12,0; 164 / 201; 18,8 dB | 10,2; 185 / 229; 19,2 dB |
| Película suave, que cabe, 2,5 Mbps | 1,0 | 30,2; 42 / 57 | 30,2; 50 / 65 |
| | 0,75 | 30,2; 38 / 53 | 30,2; 48 / 64 |
| Película suave, que cabe, 1 Mbps | 1,0 | 30,2; 50 / 65 | 30,2; 55 / 70 |
| | 0,5 | 30,2; 36 / 51 | 30,2; 47 / 66 |

### Una subida brusca de la red

De 1,25 a 12,5 Mbps con una película suave, y de 4,8 a 12 con una de ruido, por hardware y por software, con límite de imágenes por segundo y sin él: 16 ejecuciones. Ninguna imagen saltada por el codificador, cuando antes eran hasta el 13 %. Por software el bitrate nuevo se usa desde la imagen siguiente (de 0,9 a 7,7 Mbps en los primeros 250 ms), porque desde la Tarea 5b se le da el cuantizador de cada imagen y no un bitrate. Pedir además un keyframe no aporta nada (en esos 250 ms, 32 dB en vez de 34) y alarga el mayor hueco de 44 a 115 ms, así que no se pide.

### El cursor animado

Una forma nueva cada 50 ms, a 1 Mbps y en una sesión entera, con imágenes simuladas a 60 por segundo. Entre los 6 y los 14 s, dos ejecuciones de cada una; "antes" es `92b5c08`:

| | Antes: imágenes por segundo | Antes: estimación (kbps) | Ahora: imágenes por segundo | Ahora: estimación (kbps) |
|---|---|---|---|---|
| Sin cursor animado, imágenes de 1500 bytes | 60,1 y 60,1 | 1081 a 1105 y ninguna nueva | 60,1 y 60,1 | ninguna nueva |
| 18 formas de 32 × 32, imágenes de 1500 bytes | 39,0 y 42,6 | 248 a 1163 y 395 a 795 | 54,4 y 53,0 | 604 a 1064 y 543 a 1053 |
| 18 formas de 48 × 48, imágenes de 1500 bytes | 31,2 y 35,8 | 271 a 593 y 367 a 664 | 49,5 y 53,5 | 488 a 1074 y 543 a 1071 |
| 48 × 48, todas distintas, imágenes de 1500 bytes | 32,8 y 34,1 | 330 a 642 y 335 a 705 | 51,9 y 49,9 | 543 a 1073 y 488 a 1042 |
| Sin cursor animado, imágenes según el bitrate | 59,9 y 60,1 | 740 a 1406 y 769 a 1345 | 60,1 y 60,1 | 773 a 1280 y 769 a 1360 |
| 18 formas de 32 × 32, imágenes según el bitrate | 60,2 y 60,1 | 408 a 793 y 313 a 619 | 59,1 y 59,1 | 591 a 1255 y 578 a 1278 |
| 18 formas de 48 × 48, imágenes según el bitrate | 59,0 y 59,8 | 291 a 558 y 304 a 544 | 56,0 y 55,9 | 573 a 1201 y 528 a 1246 |
| 48 × 48, todas distintas, imágenes según el bitrate | 59,4 y 58,6 | 250 a 584 y 254 a 571 | 55,6 y 55,9 | 502 a 1138 y 549 a 1228 |

**La estimación ya no se desploma.** Son dos cosas:

- Las formas que el técnico ya tiene no se repiten: a unas 0,7 por segundo, las 18 tardan unos 25 s en llegar, y después solo viaja la posición.
- Mientras llegan, el video les deja sitio. Cada forma de 48 × 48 son 12 KB que salen de golpe, unos 100 ms de esa red; por encima del video formaban una cola, y la red parecía más lenta. En tres vueltas alternando, la estimación media pasa de 433 a 849 kbps con 18 formas de 48 × 48 (1025 sin cursor animado). A cambio, mientras sale una forma pasan hasta 176 ms entre dos imágenes, en vez de 120. Por muchos mensajes que haya, no lo retrasan más de 250 ms por imagen.

Lo primero solo no bastaba. No se vio antes porque el límite de 15 imágenes por segundo lo ocultaba.

### Qué no muestran estas cifras

- El monitor es de 60 Hz. En uno de 144 nada limita las imágenes a 60, como antes de esta tarea. Con una película suave simulada a 144 cambios por segundo, tres ejecuciones: por hardware, 64 imágenes por segundo a 10 Mbps y 71 a 2,5, con más retraso que a 60 (63 / 78 ms frente a 47 / 62, y 60 / 66 frente a 34 / 45); por software a 10 Mbps, unas 135, con menos (17 / 20 frente a 31 / 42).
- Que el texto se lea o no se dice por su nitidez, no porque alguien lo haya mirado.
- Sigue siendo una sola PC, con AMD y una red simulada. Con otra placa, abrir otro codificador puede tardar más.
- El tamaño de las imágenes nunca cambia en la sonda, porque lo que mueve cabe siempre: el cambio se midió con los codificadores y una conexión simulada, sin WebView2.
