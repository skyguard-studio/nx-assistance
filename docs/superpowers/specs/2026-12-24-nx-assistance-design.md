# NX Assistance: diseño

Fecha: 24 de diciembre de 2026
Estado: aprobado el 24 de diciembre de 2026

Las decisiones marcadas **[propuesta]** las tomé yo al escribir este documento. Las demás se hablaron en la conversación.

## 1. Qué es y para qué

NX Assistance es la herramienta de soporte remoto de la marca NX Computer. Un cliente que necesita ayuda abre su app; un técnico ve y controla su PC desde la suya, y puede atender varias a la vez.

Entendemos que el fin es atender clientes con marca propia, sin depender de AnyDesk o TeamViewer. **[propuesta: confirmar]**

### Objetivos

- Dos modos de acceso: sesión con código y equipo autorizado sin nadie presente.
- Contenido de las sesiones cifrado de extremo a extremo. Ni el servidor de NX puede verlo.
- Control fluido, con prioridad a la respuesta por encima de la nitidez.
- Que un cliente sin conocimientos técnicos pueda pedir ayuda sin explicaciones largas.

### Fuera del alcance inicial

macOS, Linux y móviles; audio remoto; grabación de sesiones; impresión remota; facturación o tickets; venta del servicio a otras empresas. **[propuesta]**

### Lo que sería un fracaso aunque funcione

- Que alguien pueda entrar a una PC sin que su dueño lo haya autorizado o sin que se note.
- Que robar solo el servidor, o solo la contraseña de un técnico, alcance para entrar a las PC.
- Que la imagen se vea bien pero el mouse responda con retraso acumulado.

## 2. Supuestos

- Windows 10 22H2 y Windows 11, de 64 bits. **[propuesta]**
- Una sola organización, NX Computer, con hasta 20 técnicos y 500 equipos autorizados. **[propuesta]**
- Interfaz en español, con los textos separados del código para poder traducirlos. **[propuesta]**

## 3. Enfoques considerados

| Enfoque | A favor | En contra |
|---|---|---|
| **App propia con WebRTC (elegido)** | Conexión directa, cifrado y adaptación a la red ya resueltos por un estándar probado; código propio | Hay que desarrollar captura, control y servicio de Windows |
| Adaptar RustDesk | Es lo más rápido | Licencia AGPL y dependencia de una base ajena |
| Protocolo propio sobre QUIC | Control máximo | Más trabajo y más riesgo en la parte de red |

Se eligió el primero: Rust, Tauri y WebRTC, sin usar código de RustDesk.

## 4. Cómo se usa

### 4.1 Sesión con código

1. El cliente abre un único ejecutable, sin instalar nada permanente.
2. La app muestra un código de 12 dígitos en tres grupos de cuatro.
3. El técnico, con su sesión iniciada, escribe el código que el cliente le dicta.
4. El cliente ve el nombre del técnico y los permisos pedidos: ver, controlar, archivos y portapapeles, y administrador. Puede desmarcar los que no quiera.
5. Al aceptar, empieza la sesión. Un aviso queda siempre visible con el nombre del técnico y el botón "Finalizar".
6. Al terminar, el código queda inutilizado y se quita todo componente temporal.

```
+--------------------------------------+
|  NX Assistance                       |
|                                      |
|  Dicta este código a tu técnico      |
|                                      |
|         4821  9035  1167             |
|                                      |
|  Vence en 9:42      [Nuevo código]   |
|                                      |
|  Nunca lo compartas con alguien que  |
|  te llamó sin que lo pidieras.       |
+--------------------------------------+
```

El permiso de administrador hace que Windows pida autorización **una vez, en la PC del cliente**. Si acepta, se inicia un servicio temporal que permite ver y manejar las siguientes ventanas de autorización. Sin ese permiso, el técnico ve un mensaje de "pantalla protegida" mientras esas ventanas estén abiertas. Una sesión con código no sobrevive a un reinicio.

### 4.2 Equipo autorizado

1. El cliente, o alguien frente a la PC, instala NX Assistance con permisos de administrador.
2. Elige "Permitir acceso sin estar presente" y lee quién podrá entrar y para qué.
3. Confirma **con el mouse o teclado físicos**. Mientras se muestra una ventana de consentimiento, el control remoto queda en pausa. Así, un técnico conectado no puede autorizarse a sí mismo.
4. El equipo aparece en el panel del administrador, que lo asigna a técnicos.
5. El técnico puede entrar aunque no haya nadie, incluso en la pantalla de inicio de Windows. NX Assistance no pide ni guarda la contraseña de Windows del cliente.

El cliente ve en su app que el acceso está activo, consulta los accesos anteriores y puede revocarlo en el momento. La revocación funciona aunque no haya internet. Si hay alguien usando la PC cuando entra un técnico, ve el aviso y puede finalizar.

### 4.3 App del técnico

```
+-----------------------------------------------------------+
| NX Assistance   [Recepción Pérez x] [Caja 2 x] [+]        |
+-------------+---------------------------------------------+
| Conectar    |                                             |
| [código___] |            pantalla remota                  |
|             |                                             |
| Equipos     |                                             |
| * Caja 1    |                                             |
| * Caja 2    +---------------------------------------------+
| o Oficina   | Monitor 1 v | Archivos | Chat | Ctrl+Alt+Supr |
|             | Directa · 24 ms · 60 fps       [Finalizar]  |
+-------------+---------------------------------------------+
```

- Una pestaña por PC. Solo la pestaña visible recibe video completo; las demás bajan a 1 imagen por segundo. **[propuesta]**
- Límite inicial de 8 conexiones simultáneas por técnico. **[propuesta]**
- El teclado y el mouse van únicamente a la pestaña activa.
- El administrador, además, da de alta técnicos, aprueba sus PC, asigna equipos y consulta el historial.

## 5. Arquitectura

```
 PC del cliente                              PC del técnico
+----------------+    video y control       +----------------+
| App cliente    |<========================>| App técnico    |
| (Tauri, Rust)  |  directo y cifrado       | (Tauri, Rust)  |
+-------+--------+                          +--------+-------+
        |      \      respaldo cifrado       /       |
        |       +------> Relé (TURN) <------+        |
        |                                            |
        +------------> Servidor NX <-----------------+
               cuentas, permisos, encuentro
```

### Partes

| Parte | Responsabilidad |
|---|---|
| `client-app` | Interfaz del cliente: código, consentimiento, aviso, historial y revocación |
| `client-service` | Servicio de Windows. Mantiene la identidad del equipo y arranca el agente en la sesión activa |
| `agent` | Captura, codifica y transmite la pantalla; aplica mouse y teclado |
| `technician-app` | Interfaz del técnico y del administrador |
| `server` | Cuentas, permisos, presencia, encuentro entre las PC e historial |
| `protocol` | Mensajes y versiones compartidos por todos |
| `trust` | Códigos, identidades, firmas y permisos. Se prueba por separado |

### Tecnología

- **Rust** para el agente, el servicio y el servidor; **Tauri 2 con TypeScript** para las interfaces.
- **Captura:** Desktop Duplication. El agente corre como LocalSystem cuando hay servicio, porque Windows solo permite capturar el escritorio seguro a esa cuenta.
- **Video:** H.264 con los codificadores de Windows Media Foundation: por hardware si existe, por software si no.
- **WebRTC en el técnico:** el que trae WebView2, el motor de Tauri en Windows, con el búfer de espera pedido al mínimo.
- **WebRTC en el cliente:** `str0m`, que da control directo sobre el envío. No trae cliente TURN, así que hay que añadir uno.
- **Servidor:** Axum y PostgreSQL en un VPS, y `coturn` como relé.
- **Licencias:** solo dependencias compatibles con distribución comercial cerrada, comprobadas automáticamente.

### Canales de la conexión

| Canal | Entrega |
|---|---|
| Video | Tiempo real; se descarta lo atrasado |
| Movimiento del mouse | Sin orden ni reintentos; vale el último |
| Teclas, clics y rueda | Fiable y ordenada |
| Control y chat | Fiable y ordenada |
| Archivos | Fiable, en un canal aparte con límite de velocidad para no frenar el control |

Si se corta la conexión, el agente suelta todas las teclas y botones que hayan quedado pulsados.

## 6. Seguridad

### 6.1 De qué protege

Protege frente a: alguien que escucha la red, un servidor o relé comprometido, el robo de la contraseña de un técnico, la adivinación de códigos y un técnico que intenta entrar a equipos no asignados.

No puede proteger una PC que ya esté controlada por malware, ni a un cliente al que convencen de aceptar una conexión fraudulenta. Para esto último solo ayudan los avisos, el nombre verificado del técnico y que únicamente técnicos aprobados puedan usar códigos.

### 6.2 Cifrado de extremo a extremo

WebRTC cifra con DTLS-SRTP. Eso por sí solo no basta: quien controle el servidor podría intercambiar las claves al presentar a las dos PC. Por eso cada extremo comprueba la huella de la clave del otro por un medio que el servidor no controla:

- **Con código:** los primeros 4 dígitos identifican la sesión y llegan al servidor. Los otros 8 son secretos y **nunca se envían**. Ambas PC los usan en un intercambio autenticado por contraseña (PAKE), que confirma las huellas sin revelar el secreto. Los identificadores activos no se repiten.
- **Equipo autorizado:** cada PC tiene una clave privada propia y firma su huella. El otro extremo la verifica con las claves registradas en el alta.

Si la comprobación falla, la conexión se cierra antes de enviar una sola imagen. No hay opción de "continuar igual". Se usará una biblioteca de PAKE existente; no se escribirán algoritmos criptográficos propios.

### 6.3 Reglas de los códigos

- Vencen a los 10 minutos y sirven una sola vez.
- Tres intentos fallidos anulan el código. La cuenta la lleva también la PC del cliente, sin confiar en el servidor.
- El servidor limita además los intentos por técnico y por dirección de red.

### 6.4 Cuentas de técnicos

- Contraseña guardada con Argon2id y segundo paso obligatorio con app de códigos (TOTP).
- Cada PC de técnico genera su propia clave, protegida por el TPM cuando exista o por Windows (DPAPI) si no.
- Una PC nueva no puede conectarse a nadie hasta que un administrador la apruebe. Al aprobarla, ambos comparan un código de verificación de 20 dígitos derivado de su clave, en persona o por teléfono. Así, un servidor comprometido no puede colar otra PC.
- La aprobación es un certificado con el nombre del técnico, firmado por la clave de la organización y válido 30 días. La app del cliente lo comprueba también en las sesiones con código; el nombre que ve el cliente sale de ahí, no del servidor.
- La app se bloquea tras 15 minutos sin uso cuando no hay sesiones abiertas. **[propuesta]**

### 6.5 Permisos de equipos autorizados

El servidor no puede inventar permisos, porque los firma la clave del administrador:

- La clave pública de la organización viene dentro de la app del cliente. La privada vive en la PC del administrador, con una copia de recuperación cifrada que se guarda fuera de línea.
- Al inicio hay una sola PC de administrador. Se puede habilitar otra importando la copia de recuperación. **[propuesta]**
- Al asignar un equipo nuevo, el administrador compara su código de verificación con el que muestra la PC del cliente.
- Cada permiso une una PC de técnico con un equipo, y vence a los 30 días. La app del administrador renueva permisos y certificados al abrirse y avisa una semana antes.
- **Dar de baja** a un técnico corta sus sesiones, bloquea su cuenta y envía a los equipos una revocación firmada.
- **Límite conocido:** si el servidor estuviera comprometido y ocultara la revocación, un permiso ya emitido podría durar hasta su vencimiento.
- Perder la clave y su copia de recuperación obliga a dar de alta otra vez los equipos.

### 6.6 Servicio de Windows

- La interfaz corre sin privilegios. Solo el servicio y el agente tienen los necesarios.
- La comunicación interna comprueba qué programa y qué usuario están al otro lado, y acepta una lista cerrada de órdenes. No existe una orden de "ejecutar comando".
- Los archivos recibidos van a una carpeta elegida, sin abrirse solos y conservando la marca de "descargado de internet".
- Ctrl+Alt+Supr depende de una directiva de Windows. La app pedirá permiso para cambiarla en el alta del equipo y la restaurará al desinstalar.

### 6.7 Historial

Se guarda quién entró, a qué equipo, desde qué dirección, cuándo, con qué permisos, por qué terminó y los nombres y tamaños de los archivos enviados. **No** se guardan pantalla, teclas, chat ni portapapeles. Se conserva 12 meses en el servidor; el cliente ve los accesos a su PC. **[propuesta]**

## 7. Fluidez

### Metas que se medirán

| Situación | Meta |
|---|---|
| Red local, 1080p, con codificación por hardware | 55 fps o más y hasta 100 ms desde la acción hasta verla. Aspiración: 60 fps y 60 ms |
| Internet directa | Hasta 100 ms por encima del tiempo de ida y vuelta de la red. Aspiración: 70 ms |
| Sin codificación por hardware | 30 fps |
| 2 % de pérdida de paquetes | La sesión sigue usable y el retraso no se acumula |

Son metas del 95 % de las mediciones. Los resultados, por ahora con las dos partes en la misma PC, están en `docs/mediciones/etapa-1.md`.

### Cómo se consigue

- Conexión directa siempre que se pueda. El relé es solo el respaldo, y la app indica cuál se usa.
- Nunca hay más de una imagen esperando: si la red no alcanza, se descarta la vieja.
- La captura y la conversión se hacen en la placa gráfica, sin pasar por la memoria principal.
- Ante poca red bajan primero los fps y el detalle. Cuando la pantalla se queda quieta, la imagen recupera nitidez.
- El cursor se envía aparte y el técnico lo dibuja al instante.
- Sin cambios en pantalla, casi no se transmite nada.

## 8. Cuando algo falla

| Caso | Comportamiento |
|---|---|
| Corte breve | Reintenta 30 segundos y conserva la sesión; después la cierra |
| UDP bloqueado | Usa el relé por TLS en el puerto 443 |
| Servidor caído | Las sesiones directas siguen; no se pueden abrir nuevas |
| Falla el codificador de la placa | Pasa a software y lo indica |
| Cambia el monitor o la resolución | Reinicia la captura sin cerrar la sesión |
| Reinicio de un equipo autorizado | La pestaña espera y vuelve a conectar cuando arranca |
| Versiones distintas | Funcionan la actual y la anterior; con otras se pide actualizar |

Los mensajes al cliente dicen qué pasó y qué hacer, sin códigos técnicos.

## 9. Etapas

Cada etapa tendrá su propio plan y termina con algo que se puede probar.

1. **Pantalla y control con código.** Dos PC, cifrado de extremo a extremo con PAKE, consentimiento, aviso visible, mouse y teclado, y relé. El técnico usa una cuenta de prueba creada en el servidor, y su nombre aún no está verificado. Solo se ofrecen los permisos de ver y controlar. **No es apta para clientes reales.**
2. **Cuentas e historial.** Inicio de sesión con segundo paso, clave de la organización, PC de técnico aprobadas, administrador y permiso temporal de administrador en la PC del cliente.
3. **Equipos autorizados.** Servicio permanente, permisos firmados, revocación, pantalla de inicio de Windows y reinicios.
4. **Trabajo diario.** Pestañas múltiples, varios monitores, archivos, chat y portapapeles.
5. **Entrega.** Instalador firmado, actualizaciones firmadas, revisión de seguridad externa y prueba piloto.

No se instalará en PC de clientes antes de terminar la etapa 5.

### Primer riesgo a resolver

La etapa 1 empieza con una prueba corta: capturar, codificar por hardware, enviar con `str0m` y mostrar en WebView2, directo y por el relé con TLS, midiendo el retraso. Si no se acerca a las metas o el relé no resulta viable, se probará `libwebrtc` en el lado del cliente antes de seguir. El resto del diseño no cambia.

## 10. Cómo se comprueba

- **Seguridad:** pruebas de código vencido, reutilizado o adivinado; servidor que cambia claves; permiso ajeno, vencido o revocado; y consentimiento con el control remoto activo.
- **Mensajes de red:** pruebas con datos malformados en todo lo que llega del otro extremo.
- **Fluidez:** medición automática con retraso, pérdida y límites de velocidad simulados.
- **Windows:** pruebas en 10 y 11, con placas Intel, NVIDIA y AMD, y sin placa compatible; varias escalas y monitores; ventanas de autorización, bloqueo y reinicio.
- **Uso real:** una persona sin conocimientos técnicos logra iniciar una sesión sin ayuda escrita.

## 11. Lo que hace falta de NX Computer

| Qué | Para cuándo |
|---|---|
| Segunda PC con Windows para probar | Etapa 1 |
| VPS cerca de los clientes y un dominio | Etapa 1, para probar por internet |
| Logo y colores de NX Computer | Etapa 2 |
| Certificado de firma de código | Etapa 5; conviene iniciar el trámite antes |
| Texto legal de consentimiento y privacidad, revisado por un profesional del país | Antes del piloto |

## 12. A criterio de quien lo construya

Estructura interna del código, biblioteca de PAKE entre las mantenidas y revisadas, framework de interfaz, esquema de la base de datos, formato de los mensajes y herramientas de prueba, siempre que se respeten las reglas de las secciones 6 a 8.

## Referencias

- [Captura del escritorio seguro: DuplicateOutput](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutput1-duplicateoutput)
- [Ctrl+Alt+Supr por software: SendSAS](https://learn.microsoft.com/en-us/windows/win32/api/sas/nf-sas-sendsas)
- [Búfer de WebRTC: jitterBufferTarget](https://developer.mozilla.org/en-US/docs/Web/API/RTCRtpReceiver/jitterBufferTarget)
- [str0m](https://github.com/algesten/str0m)
