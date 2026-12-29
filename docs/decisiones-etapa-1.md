# Decisiones de la etapa 1

Lo que se decidió durante el trabajo sin preguntarte, para que puedas cambiar lo que no te guste. Se conserva hasta que lo revises.

## Las que más te conviene mirar

Son las que se notan al usar la aplicación.

| Qué se decidió | Por qué | Si preferís otra cosa |
|---|---|---|
| Las aplicaciones llevan adentro la dirección de tu servidor | Nadie tiene que configurar nada, y no se puede cambiar por error | Si cambia el dominio, hay que hacerlas de nuevo con `scripts\release.ps1` |
| Cerrar la ventana del cliente termina la sesión. No queda un icono al lado del reloj | Es lo más claro para el cliente | Cambio chico |
| Si el aviso de sesión no se puede mostrar, o algo lo tapa por completo 10 segundos, la sesión termina | Nadie debe ser visto sin saberlo | No se recomienda cambiarlo |
| Mientras la imagen tiene el foco, todas tus teclas van a la PC del cliente, también Alt+Tab y Windows. Quedan en la tuya Windows+L y Ctrl+Alt+Supr | Con dos caminos, algunas podían llegar en otro orden | Cambio chico |
| Podés abrir varias copias de la aplicación del técnico a la vez | Así atendés varias PC hasta que haya pestañas (etapa 4) | Cambio chico |
| Los textos hablan de "vos" | Así habla la web de NX Computer | [`textos.md`](textos.md) tiene todos |
| Los monitores de más de 1920 × 1080 se ven reducidos a ese tamaño | Las metas de retraso son para ese tamaño | Se puede subir; agrega retraso |
| Con menos de 3 Mbps, lo que se mueve se ve más chico y borroso, y al parar vuelve a ser nítido | Si no, la imagen se atrasa | Es un ajuste |
| Las metas de retraso quedaron en 100 ms en la misma red y, por internet, 100 ms más que lo que tarda la red. Las primeras eran 60 y 70 | Es lo que se midió con WebView2, en una sola PC | Bajar más pide otro visor |
| Si la sesión se corta, el técnico puede volver solo durante 30 segundos, sin que el cliente acepte otra vez | Un corte de wifi no obliga a empezar de nuevo | Se puede acortar |
| Un solo servidor, con una IP y dos nombres | Más barato y más simple de mantener | Con dos IP se separan el servidor y el relé |
| El relé de Cloudflare es una opción que se elige al hacer el servidor (`--features cloudflare`). El de siempre no la trae, y avisa si la configuración la pide | Hablar con Cloudflare necesita un compilador de C y otras bibliotecas, que el servidor del VPS no usa | Se puede incluir siempre |
| Si Cloudflare no da el relé en 3 segundos, la sesión empieza igual, sin él | Muchas conexiones son directas y no lo necesitan | Se puede avisar al técnico |
| Cada aplicación le dice al servidor su nombre y su versión (`nx-client/0.1.0`) | Cloudflare puede frenar a los programas que no se presentan | No se recomienda sacarlo |
| Desde la aplicación del cliente en adelante hubo una revisión por tarea, y rondas de arreglos solo por fallas importantes | Pediste avanzar | Lo que quedó está en la lista de más abajo |

## Detalles menores que quedaron

Se conocen, y ninguno impide la primera prueba. La revisión final decidió dónde va cada uno.

**Después de la prueba entre dos PC**

- Si un arrastre termina sobre una ventana de administrador, el botón puede quedar apretado un momento en la PC del cliente. Se decide con lo que muestre la prueba.
- Algunas placas Intel o NVIDIA podrían rechazar un ajuste del codificador y pasar a software. La barra lo diría.
- Con la pantalla quieta siguen saliendo imágenes unos 5 segundos después de conectar.

**Etapa 2**

- Las dos aplicaciones repiten el código de arranque y cierre, y dos partes repiten la configuración de TLS.
- `src/notice.ts` no tiene pruebas propias.
- Cuatro pruebas pueden fallar si la PC está muy cargada, y la del relé lento se intenta hasta tres veces.
- Un código mal escrito que coincide con el de otra PC en espera le muestra tu nombre y le da permisos del relé por 12 horas. Se resuelve con las cuentas de esa etapa.

**Etapa 3**

- Cada intento de conexión abandonado deja un socket abierto hasta que se cierra la aplicación.
- Una avalancha de paquetes puede ocupar un procesador de la PC del cliente.

**Etapa 5, con la revisión externa**

- Los paquetes sin autenticar cuentan como señal de vida: solo demoran en notar un corte.
- La primera copia del programa puede no avisar si se está cerrando o si se abrió como administrador.
- Los programas podrían cargar una biblioteca falsa puesta en su misma carpeta. Se evita al compilar con `/DEPENDENTLOADFLAG:0x800`.
- Un relé hostil puede hacer que la barra diga "Directa" cuando pasa por él. El contenido sigue cifrado.
- El cortafuegos del servidor no filtra lo que el relé manda a la propia IP del servidor. Importa solo si se instala ahí otro programa que use UDP.

**Cuando se toque `crates/media/src/encode.rs`**

- El archivo es largo: separar lo que lee las partes de H.264.
- Una caja vacía puede llegar a `from_raw_parts`.

El resto de lo anotado se descartó: ya estaba corregido, eran pruebas que podrían ser más amplias, o mejoras de rendimiento que pediste dejar.

## Todas

En el orden en que se tomaron y con las palabras de ese momento, bastante técnicas. Cada una dice qué, por qué y qué cuesta si está mal. "Task" es una tarea del [plan](superpowers/plans/2026-12-24-etapa-1-pantalla-y-control.md).

### Antes de empezar

1. accept(offer, ice) es la API de producción y accept_with(offer, ice, TestNet) existe solo con la feature test-net (red simulada y quitar candidatas directas) — la firma del plan exigiría un tipo inexistente sin la feature — costo si es erróneo: renombrar.
2. AgentConfig recibe un VideoSource (trait en crates/agent) y un InputSink — las pruebas piden video simulado — costo: mover un trait.
3. CodeGuard usa std Instant recibido por parámetro; el agente lo obtiene de tokio::time — permite avanzar el reloj en pruebas — costo: bajo.
4. Los pasos a mano, con VPS o segunda PC se anotan en docs/pendientes-manuales.md y no bloquean; nunca se dan por hechos — costo: defectos vistos más tarde.
5. Las pruebas hardware usan solo ventanas propias, breves; no cambian la escala ni el firewall de esta PC — es la PC de uso del usuario — costo: 150 % queda manual.
6. git init y .gitignore ya hechos por el controlador; Task 1 parte del workspace.

### Tarea 1: mensajes

7. resume_token, contenido de teclas y píxeles también se ocultan en Debug — el spec prohíbe teclas e imágenes en registros y el token permite retomar una sesión — costo: depurar es algo más incómodo.
8. Los commits llevan solo el nombre de su autor — así lo pediste al publicar el código — costo: ninguno.

### Tarea 2: captura

9. Monitor principal girado entra en Task 2 — el spec exige que lo que se ve y se controla coincida, y una pantalla vertical se vería de lado — costo: un campo más en Frame.
10. cursor.rs separado de capture.rs — responsabilidad propia; el plan no lo listaba — costo: ninguno.
11. Se aceptan Converter::new(&Gpu), Gpu::device() y el sondeo de 1 ms — el bloqueo retrasaría al codificador; medir CPU en release en Task 5 — costo: ~1 ms y algo de CPU.
12. GPU sin rotación devuelve RotationUnsupported — error claro permitido; Task 8 debe mostrarlo — costo: esos equipos girados no funcionan en etapa 1.

### Tarea 3: codificación

13. La meta de 12 ms se juzga en release, que es lo que recibe el cliente; el límite no cambia y check.ps1 (Task 14) corre hardware en release — costo: prueba sin margen, puede fallar a veces. Decide de verdad la medición completa de Task 5, comparando hardware y software.
14. Dos ⚠️ se confirman como huecos reales y entran en la ronda 1: marca de tiempo exacta (un driver que redondee mata el codificador) e imagen descartada por el control de tasa (debe dar None, no error) — el objetivo son PC de clientes con cualquier placa — costo: algo de lógica extra.
15. Hallazgo 3, opción C (se queda como está; una imagen descartada cuesta 1 s y Task 13 pasa a software) — A y B dependen de drivers que no podemos probar y podrían perder imágenes; C nunca mezcla imágenes — costo: corte de ~1 s en esas placas. Comprobar en Intel y NVIDIA (Task 14, manual); si pasa, evaluar A.
16. La prueba automática exige p95 < 16,6 ms (lo necesario para 60 fps) e imprime la comparación con la meta de 12 ms — una prueba que falla 2 de 5 veces sin que nada cambie no detecta regresiones; 12 ms es del plan, no del spec, cuyo límite es 60 ms de punta a punta (Task 5) — costo: una regresión de 12 a 16 ms solo se ve en la cifra impresa. Incumplimiento informado al usuario.

### Tarea 4: transporte

17. HostPeer gana una consulta de "listo para video" y solo se codifica cuando lo está — descartar antes de codificar no rompe la cadena de deltas (683/687 frente a 60/721) y cumple "nunca más de una imagen esperando" — costo: un método más; el agente (Task 8) y la sonda (Task 5) deben usarlo.
18. Se aceptan los límites añadidos (85 %, 5 s de silencio, 30 s para conectar, 256 mensajes) — acotan recursos y retraso. Task 10 no debe descontar el 85 % dos veces.
19. Separar de host.rs el envío de video — 892 líneas con dos responsabilidades.
20. La falta de aserción de cierre en wrong_fingerprint_never_connects entra en la ronda 1 — "si falla una comprobación de seguridad se cierra la conexión" es una restricción global y debe quedar fijada por prueba — costo: ninguno.

### Tarea 5: visor y medición

21. Se quita el keyframe cada 10 s del plan; solo a pedido — propuesto al usuario y aceptado — costo: ninguno conocido.
22. El seguimiento del bitrate se adelanta de Task 10 a 5b, en crates/media/src/quality.rs; fps y escala siguen en Task 10 — costo: bajo.
23. Se corrige dentro de Task 5b (enmienda 1 del brief): se conserva la cifra por clic y se añade otra ponderada por tiempo, calculada desde los registros de imágenes; línea base repetida — dos implementadores a la vez no pueden tocar la sonda — costo: la revisión de 5 se cierra con la de 5b.
24. Una meta solo se da por cumplida si la cumplen ambos p95; el final sigue siendo expectedDisplayTime — es lo más estricto — costo: ~16 ms en contra.
25. RTX en la oferta aceptado; deny.toml solo Windows aceptado por ahora.
26. Los menores de rate.rs/encode.rs entran en la ronda 1 porque tocan el mismo código — costo: ninguno.
27. Metas vigentes lan p95 <=100 ms y 55 fps, internet p95 <=140 ms (100 sobre la red); 60/70 ms quedan como aspiración — medido 83-92 y 121-129 — costo: editar dos líneas. El "no cumple" de mediciones frente a las metas originales no se reescribe. WebCodecs y visor nativo descartados por ahora.

### Tarea 6: relé

28. Las observaciones de Task 6 no bloquean la revisión; la renovación de permisos (sesiones de más de 5 min por relé) no se probó y va como riesgo concreto al revisor — costo: una sesión larga podría cortarse.
29. "Nunca hay más de una imagen esperando" se refiere a imágenes sin codificar o enviar, no a paquetes ya en la cola del relé; aun así se descartan los viejos (menor 1) — costo: retraso breve tras una caída por TLS.
30. Menores 1, 2 y 3 entran en la ronda 1 (mismo código y sesiones largas) — costo: ninguno.
31. Lo no verificable desde el diff (coturn real, credenciales vencidas, firewall real) queda en el paso 4 y pendientes-manuales; WebView2 como técnico por relé, en Task 13/14 — no hay VPS todavía.

### Tarea 7: código y confianza

32. SecureChannel::seal devuelve Result y da error en el lado del cliente antes de abrir un mensaje válido del técnico — la regla del plan queda impuesta por el tipo y no por quien lo use — costo: Tasks 8, 11 y 12 manejan un Result.
33. AccessCode::generate devuelve Result si el identificador no son 4 dígitos — viene del servidor, que no es de confianza — costo: ninguno.
34. Tras un open fallido el SecureChannel queda inservible — "Si falla una comprobación de seguridad se cierra la conexión" — costo: un servidor malicioso puede cortar la negociación, cosa que ya puede hacer.
35. Las observaciones de Task 7 son reglas para quien use el crate, no fallas suyas; pasan a Tasks 8, 11 y 12 — el diseño (el técnico prueba primero) viene del plan — costo: un servidor malicioso prueba 1 de 10^8 por cada intento que haga el técnico.

### Tarea 8: servidor y sesión

36. Los 4 menores de Task 7 se resuelven al empezar Task 8, que es quien usa el crate: succeeded() devuelve Result (Used la segunda vez), plazo corto para una negociación pendiente, comprobar Kind en la documentación, y las pruebas de PAKE alterado para ambos lados — costo: Task 8 toca nx-trust.
37. Task 8 se divide en 8a (crates/server) y 8b (crates/agent, crates/input, menores de nx-trust) — son revisables por separado y juntas darían un diff enorme — costo: una revisión más.
38. Decisiones del servidor en task-8a-amendment.md (salas, límites, proxy TLS delante, credenciales TURN de 12 h, deny para Linux) — completan lo que el plan no decía — costo: valores fáciles de cambiar.
39. Toda prueba o script de un subagente lleva tope de tiempo, y cada espera lleva un aviso propio del controlador — una espera sin tope costó 9 horas — costo: ninguno.
40. Decisiones de la sesión del cliente en task-8b-amendment.md — hasta que abre el primer mensaje sellado, un código equivocado y un mensaje alterado no se distinguen, así que ambos gastan un intento; después, cualquier falla es Ended(Security) — costo: un servidor malicioso puede agotar los 3 intentos y obligar a pedir otro código.
41. Accept debe corresponder a la petición que vio el cliente (identificador si hace falta) — evita aceptar a un segundo técnico por error — costo: Task 11 pasa ese identificador.
42. Las observaciones de Task 8a no bloquean la revisión: Linux, proxy TLS, coturn y carga real pasan a Task 14; KillSignal=SIGINT va en el archivo de servicio de Task 14; el tope de 4 hashes sin prueba queda a juicio del revisor — costo: un fallo propio de Linux aparecería recién en Task 14.
43. Los menores 1, 3, 4, 5, 6 y 7 entran en la ronda 1 (mismo código, y expuesto a Internet) — costo: un diff algo mayor.
44. El menor 2 (tramas vacías sin contar) se queda en corregir el comentario — solo gasta procesador en proporción al ancho de banda del atacante; una capa propia bajo la biblioteca añade más riesgo — costo: el límite de tráfico queda en el proxy (Task 14).
45. La parte B se divide en 8b (nx-trust, señalización, negociación, permiso y sesión con video simulado) y 8c (video real: captura, codificación, cursor, pantalla quieta) — 8b es seguridad y 8c rendimiento, se revisan con criterios distintos — costo: una revisión más.
46. Encargo de 8c escrito en task-8c-brief.md — la sonda pasa a medir el bucle del producto en vez de tener una copia (si no, las mediciones de Tasks 10 y 13 no dirían nada del producto) — costo: 8c toca tools/latency-probe y hay que volver a medir los cuatro perfiles.
47. Tamaño de imagen = el del monitor, reducido a 1920x1080 si no cabe, nunca ampliado; cambio de tamaño a mitad de sesión con codificador nuevo entra en 8c; DeviceLost y paso a software quedan en Task 13 — la spec fija metas en 1080p y no pide más — costo: monitores 1440p/4K se ven reducidos.
48. nx-transport puede cambiar para decir por qué terminó — la enmienda no lo previó y sin eso un ataque se ve como falla de red — costo: pequeño, sin tocar el camino del video.
49. InputSink en hilo propio con cola limitada y nuevo EndReason::InputUnavailable, en vez de solo documentar que no bloquee — SendInput espera a los ganchos de otros programas y puede tardar cientos de ms — costo: un cambio de hilo por evento (se mide).
50. Menores 1 a 5 de 8b entran en la ronda 1 (mismo código; el 3 evita otro bloqueo de pruebas).
51. Los códigos nuevos automáticos tras una caída del servidor siguen sin tope (menor 7, pedido por la enmienda) — 2 pruebas gratis por código, ~1 código por minuto, 1 en 35.000 por día y además la persona debe aceptar — costo: si se quiere menos, tope en Task 11.
52. Los menores A y B entran en la Tarea 8c (sección 7 de su brief) — 8c modifica live.rs y son dos cambios de pocas líneas; hands.rs solo se toca para el B — costo si está mal: ninguno apreciable, se revisan con 8c.
53. Solo el ReleaseAll del final de la sesión se registra siempre; los del técnico, una vez por sesión — máximo dos líneas por sesión — costo si está mal: menos detalle en el registro. El revisor de 8c debe comprobarlo.
54. Las reservas de 8c son observaciones y no frenan la revisión — el margen de internet (meta 140) es igual con el código de antes; se mira en Task 10 y se vuelve a medir en Task 14 con dos PC — costo si está mal: la meta de internet podría no cumplirse en una red real.
55. El gancho de teclado del técnico pasa de Task 9 a Task 12 — keyboard.rs ya figura en los archivos de Task 12 y necesita su ventana y su sesión — costo si está mal: ninguno, sigue dentro de la etapa.
56. SendInput no avisa cuando Windows descarta lo enviado a una ventana de administrador; Task 9 compara niveles de integridad y agrega un mensaje de control para el técnico — el plan pide el aviso y no hay otra forma — costo si está mal: aviso de más o de menos.
57. Cada clic y giro de rueda lleva antes su posición por el canal input — el canal pointer puede perder o demorar movimientos y el clic caería en otro lugar.
58. Los 5 menores de 8c entran en la ronda 1 — tocan director.rs, video.rs, slice.rs y encode.rs, que son lo que se corrige, y el 1 incumple una regla del brief — costo si está mal: una ronda algo más larga.
59. Las formas del cursor usan como máximo ~1/10 de la tasa; las posiciones siguen con la última forma enviada — costo si está mal: un cursor animado se ve con menos cuadros en redes lentas (Task 10 lo mejora con la memoria de formas).
60. Las reservas de la ronda 1 (cursor animado a 1 Mbps baja la estimación; 16-25 s en quedar nítido a 1 Mbps; límites sin comprobar en Intel/NVIDIA) son observaciones — cumplen lo pedido y hay lugar previsto para ellas (Task 10: memoria de formas e imagen menor con menos de 5 Mbps; Task 14: otras placas) — costo si está mal: imagen más tosca en redes lentas con un cursor animado.

### Tarea 9: mouse y teclado

61. Un aviso de UAC o la pantalla bloqueada cuentan como entrada rechazada, con el mismo aviso al técnico (sección 7 de task-9-amendment.md) — SendInput no puede actuar en otro escritorio en esta etapa — costo si está mal: el texto de administrador aparece también con la PC bloqueada; Task 12 puede afinarlo.
62. Task 10 mide antes de construir la escala menor y no reduce texto que se lee o se escribe — la pantalla nítida de 8c ya resuelve lo que pedía on_idle, y cambiar de tamaño cuesta un codificador nuevo y un keyframe — costo si está mal: menos fluidez en redes de menos de 3 Mbps.
63. En Task 10 el id de la forma del cursor pasa a ser un lugar fijo (0..64) — evita reenviar formas y acota la memoria de los dos lados — costo si está mal: un cambio chico del protocolo, todavía sin versiones publicadas.
64. Antes de revisar, lo que el técnico soltó mientras Windows rechazaba se levanta en cuanto el rechazo termina, también después de la sesión (sección 8 de task-9-amendment.md) — la enmienda solo preveía el próximo ReleaseAll; Ctrl+Shift+Enter dejaría Ctrl y Shift apretados en la PC del cliente — costo si está mal: una vuelta más, cambio chico en tracked.rs y hands.rs.
65. Las demás reservas de Task 9 son observaciones (movimiento atrasado después de un clic: cada clic lleva su posición; common/mod.rs ya anotado) — costo si está mal: el puntero salta un instante con pérdida de paquetes.
66. Una pulsación nueva que el sink rechaza se olvida enseguida — la regla de la sección 2 de la enmienda ("se olvida solo cuando la liberación tuvo efecto") causaba el hallazgo; el contrato dice que un error es "sin efecto" — costo si está mal: si Windows rechazara y a la vez apretara, quedaría una tecla sin levantar (SendInput de un solo evento no lo hace).
67. Los menores de Task 9 entran en la ronda 1 — son el mismo código (tracked.rs, win.rs, hands.rs) o pocas líneas, y el 2 y el 3 dejan teclas olvidadas o sueltan de más — costo si está mal: una ronda algo más larga.

### Tarea 10: calidad, y lo que se fue decidiendo para las aplicaciones

68. El menor de win.rs entra en Task 10 con commit propio — la sección 8 lo pide y son pocas líneas; no abre otra ronda porque es Minor y hace falta una combinación rara — costo si está mal: Task 10 toca un crate más.
69. Dirección del servidor fijada al compilar (NX_SERVER), sin ella la app lo dice en pantalla — el plan no lo define y todavía no hay VPS — costo: recompilar al tener dominio.
70. Cerrar la ventana principal cierra la app y termina la sesión, sin icono en la bandeja — lo más claro para el cliente — costo: si se prefiere que siga abierta, cambio chico.
71. Sin aviso visible no hay sesión (si el aviso falla, se finaliza) — la spec exige aviso siempre visible — costo: una falla de WebView2 corta la sesión.
72. Una segunda copia del programa trae al frente la primera — un cliente apurado hace doble clic dos veces — costo: mínimo.
73. El tope de imágenes por segundo de la tabla del plan se quita, salvo que medido ayude a lo que no cabe — solo empeoró lo liviano (slow 46→15 fps con el mismo retraso; película suave 30→15 y +25-45 ms) y el usuario pone primero retraso y fluidez — costo si está mal: volver a ponerlo; en una red real más imágenes podrían mover la estimación.
74. Se aceptan 1,24/1,83 s hasta la primera imagen chica a 1 Mbps (meta 1 s) y huecos de 332/364 ms (meta 300) — eran metas mías de la enmienda, solo a 1-2,5 Mbps, y bajarlas pide mucho más código — costo: un tirón algo más largo en redes muy lentas.
75. Las 5 reservas del informe final son observaciones — (1) metas ya aceptadas; (2)(4) solo entre 1 y 2,5 Mbps; (3) igual que en BASE; (5) la prueba depende de la barra de tareas — costo si está mal: algo menos de fluidez en redes muy lentas o monitores de 144 Hz.
76. Cursor propio → flecha normal siempre que la forma se saldría de la imagen o el puntero esté fuera, sin excepción para los chicos — el requisito es que el cliente no pinte fuera de su imagen, y en los bordes casi siempre hay una flecha — costo si está mal: cerca del borde no se ve la mano o el cursor de texto.
77. "no más de un cambio cada 5 s" vale como promedio — el texto a tamaño completo no puede esperar — costo: dos cambios seguidos en 1 s, cada 10 s como mucho.
78. Los 6 menores entran en la ronda 1 — mismo código y pocas líneas — costo: ronda algo más larga.
79. Tamaño después de desplazar: a lo sumo 1 s para volver si lo que sigue cabe solo; sin reintentos periódicos visibles (máx. uno cada 30 s) — costo si está mal: borroso hasta 30 s en algún caso raro.
80. Se acepta b399093 (fuera de los hallazgos): una película que cabe ya no se achica al abrirse con la página, a cambio de que a 1 Mbps por hardware lo muy rápido se achique a los 1,24-1,42 s (antes 0,88-1,24) — el texto borroso mientras dure un video molesta más que 0,3 s de demora al desplazar en la red más lenta — costo si está mal: quitar `is_less` en motion.rs.
81. Se acepta que una película que cambia tanto como el movimiento justo anterior, sin pausa de 0,3 s, quede chica hasta que pare — caso raro, solo con menos de 3 Mbps — costo: borroso en ese caso.
82. Además de comparar lugares sobre un tiempo fijo, un error de la regla tiene que costar poco: vuelve a achicar enseguida, y un intento a tamaño completo a los 30 s, 60, 120, 240 — es la tercera señal que falla en un caso no probado; así nada que quepa queda borroso para siempre — costo si está mal: un tirón de 2-3 s cada 30 s o más con video que no cabe.
83. Límite de 2 h a la búsqueda de la regla; si no sale, BLOCKED y decido yo (salida prevista: volver a tamaño completo solo con los intentos).
84. Se aceptan los tres desvíos de la ronda 2 (prueba de 1 s, intento a los 30 s si cambia menos que lo que se sabe que no cabe, el doble de lugares = otro movimiento) y la prueba acotada a 1 s — los codificadores reales tardan 0,45-0,85 s en dejar nítida la página — costo si está mal: hasta 31 s borroso en un caso raro.
85. Se aceptan los costos informados: un intento fallido son 1-2 s con pocas imágenes (hueco de hasta 1 s a 1 Mbps); lo que no cabía y empieza a caber en los mismos lugares puede tardar 4 min; con un codificador simulado que ahorra, 37 de 800 casos duran más de 2 s (no visto con los reales).
86. El intento termina también por tiempo (3 s) — lo probó el revisor en su copia — costo si está mal: algo cerca del límite cambia de tamaño más seguido.
87. Se acepta que con un codificador que ahorra un intento dure más de 2 s (15 a 30 fps, no visto con los reales).
88. Se aparta la falla de motion.rs:133-136 (un intento de volver a tamaño completo puede no terminar): se aparta por decisión del usuario — real, solo redes lentas, nada depende de esto — arreglo de pocas líneas ya probado por el revisor (cerrar el intento a los 3 s) en task-10-findings-3.md; tomarlo si otra tarea toca motion.rs o en la revisión final. etapa-1.md:689 ("hasta unos 30 s") no vale en ese caso.

### Tarea 11: aplicación del cliente

89. Proceso más liviano desde Task 11 — una revisión por tarea, rondas solo por Critical/Important de seguridad o de que algo no funcione, sin pruebas de mutación ni tablas de medición — lo pide el usuario — costo si está mal: más detalles menores para la revisión final.
90. Los textos de las apps usan voseo ("Dictá", "Aceptá"), y reemplazan a los fijados en el plan y el diseño — la web de NX Computer habla así — costo si está mal: cambiar es.json. Vale también para Task 12; alinear diseño y plan al final.
91. Se corrige dentro de Task 11 — SetWindowPos(HWND_TOPMOST) en cada control cubre las ventanas comunes, no las de banda superior (Administrador de tareas "Siempre visible", teclado en pantalla) — tapado 2 controles seguidos: se muda a un lugar libre; tapado en todos 10 s: termina la sesión (noticeUnavailable) — costo si está mal: una sesión legítima cortada si algo tapa toda la pantalla.
92. Las superposiciones transparentes a los clics (LAYERED+TRANSPARENT) no cuentan como tapar — para usarlas hay que ejecutar un programa propio en la PC, y ahí ya no hay defensa posible — costo si está mal: aviso tapado por un programa malicioso ya instalado.
93. Todas las teclas pasan por el gancho mientras la imagen tiene el foco, no solo las especiales — con dos caminos, soltar Alt puede llegar antes que Tab — costo si está mal: 1-3 ms más por tecla.
94. Se permiten varias copias de la app del técnico a la vez — así atiende varias PC hasta que haya pestañas — costo si está mal: ninguno.
95. connect.rs a un crate compartido y lo común de las ventanas a crates/shell — evita copiar código entre apps — tope 45 min cada uno.

### Tarea 12: aplicación del técnico

96. Se acepta que nx-signal incluya también signal.rs del agente — evita copiar 200 líneas de Resume — costo si está mal: ninguno, las pruebas del agente pasan.

### Tarea 13: cortes

97. Un solo VPS con una IP y dos nombres; nginx reparte el 443 por SNI entre coturn y nx-server — pedir dos IP complica al usuario — costo si está mal: usar otro puerto o segunda IP, solo cambia deploy/.
98. Nada de VPS ni segunda PC en Task 14; queda una guía corta (máx. 12 pasos) para el usuario — no los tenemos — costo: lo propio de internet real se ve después.

### Tarea 14: comprobación completa

99. Los menores 1-4 y 6-8 de Task 14 entran en la ronda 1 — pocas líneas en lo que el implementador acaba de escribir, y achican la pasada final — costo si está mal: ronda algo más larga.
100. La re-revisión de la ronda 1 de Task 14 y la revisión final corren a la vez — las dos solo leen, y lo que quede de una entra en la pasada única de arreglos — costo si está mal: la final mira unas líneas que podrían cambiar.

### Revisión final

101. El camino directo se corrige entero ahora (1a y 1b), no solo 1a — el diseño dice "directa siempre que se pueda", el usuario pone primero el retraso, y no es perfeccionar rendimiento sino que algo prometido no funciona — costo si está mal: 1-2 h más de trabajo.
102. El desborde por la rueda se arregla en el agente y no en la página — bufferedAmount no cuenta lo que ya está en vuelo, y así vale con cualquier emisor — costo si está mal: algún giro de rueda perdido tras un corte.
103. Triage de menores aceptado tal como lo propuso la revisión final (arreglar L73 y README:213; el resto a etapas 2, 3 y 5 o descartado) — costo si está mal: detalles sin efecto conocido.
104. El espacio de trabajo .superpowers/sdd/… se conserva hasta la primera prueba entre dos PC, en vez de borrarlo ahora — si algo falla ahí harán falta los informes de cada tarea; está fuera de git — costo si está mal: 6 MB de más.
