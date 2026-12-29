# Textos de las dos aplicaciones

En el orden en que aparecen, para corregirlos. Lo que está entre llaves lo completa el programa: `{nombre}` es el del técnico.

Este archivo se hace con `node scripts/textos.mjs`. Para cambiar un texto hay que cambiarlo en el `es.json` de su aplicación y volver a hacerlo.

## Lo que lee el cliente

En `apps/client/src/i18n/es.json`.

### Siempre a la vista

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| NX Assistance | Título de la ventana | `title` |
| Assistance | Debajo del logo | `brand` |
| Versión de prueba: no usar con clientes | Abajo a la izquierda | `testBuild` |
| Licencias | Botón, abajo a la derecha | `licences.open` |
| Licencias de otros programas que usa NX Assistance | Encima del texto de las licencias | `licences.title` |
| Cerrar | Botón, debajo del texto | `licences.close` |

### El código

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| Preparando el código… | Al abrir, un momento | `code.preparing` |
| Dictá este código a tu técnico | Encima del código | `code.title` |
| Vence en {tiempo} | Debajo del código, con la cuenta regresiva | `code.expires` |
| Nunca lo compartas con alguien que te llamó sin que lo pidieras. | Debajo de la cuenta | `code.warning` |
| Nuevo código | Botón | `code.new` |
| El código venció. | A los 10 minutos | `code.expired` |
| Este código ya no sirve: alguien lo escribió mal tres veces. | Después de tres intentos equivocados | `code.invalidated` |
| No hay conexión con el servicio. Seguimos intentando. | Sin internet, o con el servidor apagado | `offline.title` |
| Esta versión no tiene un servidor configurado. | Solo si el programa se hizo sin la dirección del servidor | `code.noServer` |

### El pedido del técnico

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| {nombre} quiere conectarse a tu PC | Título | `consent.title` |
| Un técnico | En lugar del nombre, si no llegó ninguno | `someone` |
| Nadie verificó este nombre. Aceptá solo si es la persona a la que le dictaste el código. | Debajo del título | `consent.unverified` |
| Qué le permitís | Encima de las dos casillas | `consent.allows` |
| Ver mi pantalla | Casilla, siempre marcada | `consent.view` |
| Controlar mouse y teclado | Casilla, se puede desmarcar | `consent.control` |
| Aceptar | Botón | `consent.accept` |
| Rechazar | Botón | `consent.reject` |

### La sesión, en la ventana y en el aviso

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| Conectando con {nombre}… | Después de aceptar, un momento | `active.connecting` |
| {nombre} está conectado | Durante la sesión | `active.connected` |
| Ve tu pantalla y puede usar tu mouse y tu teclado. | En la ventana, si puede controlar | `active.control` |
| Ve tu pantalla. No puede usar tu mouse ni tu teclado. | En la ventana, si solo puede mirar | `active.viewOnly` |
| Finalizar | Botón, en la ventana y en el aviso | `active.finish` |
| Finalizando… | El mismo botón, después de apretarlo | `active.finishing` |
| Se cortó la conexión con {nombre}. Reintentando… | En la ventana, durante un corte | `active.reconnecting` |
| Reconectando con {nombre}… | En el aviso, durante un corte | `active.reconnectingNotice` |

### Cómo terminó

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| Finalizaste la sesión. | Terminó el cliente | `ended.reason.clientFinished` |
| El técnico finalizó la sesión. | Terminó el técnico | `ended.reason.technicianFinished` |
| Nadie respondió a tiempo y la conexión se rechazó. | Pasaron dos minutos sin aceptar ni rechazar | `ended.reason.timedOut` |
| Se perdió la conexión con el técnico. Revisá tu internet y pedí un código nuevo. | Un corte de más de 30 segundos | `ended.reason.connectionLost` |
| Cerramos la conexión porque no pudimos comprobar que fuera segura. Hablá por teléfono con tu técnico antes de volver a intentarlo. | Las dos PC no se reconocieron: puede ser un ataque | `ended.reason.security` |
| No se pudo mostrar la pantalla de esta PC. | No se pudo capturar la pantalla | `ended.reason.screenUnavailable` |
| No se pudieron usar el mouse y el teclado de esta PC. Cerrá NX Assistance y volvé a abrirlo. | No se pudo usar el mouse o el teclado | `ended.reason.inputUnavailable` |
| Cerramos la conexión porque no se pudo mostrar el aviso de que alguien está conectado. | Algo tapó el aviso durante 10 segundos | `ended.reason.noticeUnavailable` |
| NX Assistance tuvo un problema. Cerralo y volvé a abrirlo. | Una falla del programa | `ended.reason.broken` |
| Volver | Botón, si no se ofrece un código nuevo | `ended.back` |

### Mensajes de Windows, fuera de la ventana

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| A esta PC le falta un componente de Windows que NX Assistance necesita: Microsoft Edge WebView2.<br><br>Descargalo de Microsoft, instalalo y volvé a abrir NX Assistance:<br>https://go.microsoft.com/fwlink/p/?LinkId=2124703<br><br>Si no sabés cómo hacerlo, llamá a tu técnico. | La PC no tiene WebView2 | `native.noWebview` |
| NX Assistance tuvo un problema y se cerró. Volvé a abrirlo. | El programa se cerró por una falla | `native.crashed` |

## Lo que lee el técnico

En `apps/technician/src/i18n/es.json`.

### Siempre a la vista

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| NX Assistance Técnico | Título de la ventana | `title` |
| Assistance | Debajo del logo | `brand` |
| Versión de prueba: no usar con clientes | Abajo a la izquierda, y en la barra de la sesión | `testBuild` |
| Licencias | Botón, abajo a la derecha | `licences.open` |
| Licencias de otros programas que usa NX Assistance | Encima del texto de las licencias | `licences.title` |
| Cerrar | Botón, debajo del texto | `licences.close` |

### La clave

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| Clave de técnico | La primera vez | `key.title` |
| Es la que te dio NX Computer. Queda guardada solo en esta PC y para tu usuario de Windows. | Debajo del título | `key.hint` |
| Guardar | Botón | `key.save` |
| Cancelar | Botón, si ya había una | `key.cancel` |
| Eso no es una clave de técnico. Copiala entera y volvé a pegarla. | Lo que se pegó no es una clave | `key.invalid` |
| No se pudo guardar la clave en esta PC. Probá de nuevo. | Windows no dejó guardarla | `key.notSaved` |

### El código del cliente

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| Código del cliente | Título | `code.title` |
| Los 12 números que te dicta. | Debajo del título | `code.hint` |
| Conectar | Botón | `code.connect` |
| Cambiar clave | Botón | `code.changeKey` |
| El código tiene 12 números. Escribilo de nuevo. | Faltan o sobran números | `ended.malformedCode` |

### La espera

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| Buscando la PC del cliente… | Buscando ese código | `waiting.joining` |
| Esperando que el cliente acepte… | El cliente está viendo el pedido | `waiting.consent` |
| Tiene dos minutos para responder en su pantalla. | Debajo del anterior | `waiting.consentHint` |
| Conectando… | El cliente aceptó | `waiting.connecting` |
| Cancelar | Botón | `waiting.cancel` |

### La sesión

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| Pantalla de la PC del cliente | No se ve: lo lee el Narrador sobre la imagen | `session.screen` |
| Directa | Abajo: las dos PC están conectadas directamente | `session.direct` |
| Por relé | Abajo: la conexión pasa por el relé | `session.relayed` |
| {n} ms | Abajo: cuánto tarda en ir y volver un mensaje | `session.rtt` |
| {n} fps | Abajo: imágenes por segundo | `session.fps` |
| Solo mirar | Abajo, si el cliente no permitió controlar | `session.viewOnly` |
| Por software | Abajo, si la imagen no la prepara la placa de video del cliente | `session.software` |
| Finalizar | Botón | `session.finish` |
| Se cortó la conexión. Reintentando… | En lugar de la imagen, durante un corte | `session.reconnecting` |
| Pantalla protegida: el cliente debe responder en su PC | El cliente tiene una ventana de permiso o la pantalla bloqueada | `session.notice.screenProtected` |
| Esta ventana requiere permisos de administrador | Se hizo clic o se escribió en una ventana de administrador | `session.notice.inputRefused` |
| No se puede mostrar la imagen en esta PC. Finalizá y volvé a conectarte. | Llega la imagen y no se puede mostrar | `session.notice.imageFailed` |

### Por qué no empezó, o cómo terminó

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| Ese código no existe o ya venció. Pedile uno nuevo al cliente. | No hay ninguna PC con esos primeros 4 números | `ended.badCode` |
| El código no es correcto. Pedile al cliente que te lo repita: después de tres errores deja de servir. | Los otros 8 no son los correctos | `ended.wrongCode` |
| Otro técnico ya está usando ese código. | Otro técnico entró antes | `ended.busy` |
| Hubo demasiados intentos. Esperá unos minutos y volvé a probar. | Demasiados intentos en un minuto | `ended.rateLimited` |
| Tu clave de técnico no es válida. Revisala. | El servidor no conoce la clave | `ended.unauthorized` |
| Esta versión de NX Assistance no es compatible. Actualizala. | Las dos aplicaciones, o el servidor, son de versiones distintas | `ended.version` |
| No se pudo conectar con el servicio. Revisá tu internet. | Sin internet, o con el servidor apagado | `ended.noService` |
| El cliente no aceptó la conexión. Pedile un código nuevo para volver a intentar. | El cliente rechazó o no respondió | `ended.rejected` |
| El código dejó de servir o la PC del cliente se desconectó. Pedile uno nuevo. | El cliente cerró la aplicación o pidió otro código | `ended.codeGone` |
| El cliente finalizó la sesión. | Terminó el cliente | `ended.clientFinished` |
| Se perdió la conexión con la PC del cliente. | Un corte de más de 30 segundos | `ended.connectionLost` |
| Cerramos la conexión porque no pudimos comprobar que fuera segura. Llamá al cliente antes de volver a intentar. | Las dos PC no se reconocieron: puede ser un ataque | `ended.security` |
| La PC del cliente no puede mostrar su pantalla. | La PC del cliente no pudo capturar su pantalla | `ended.screenUnavailable` |
| La PC del cliente dejó de aceptar el mouse y el teclado. | La PC del cliente no pudo usar el mouse o el teclado | `ended.inputUnavailable` |
| Volver | Botón, cuando no conviene volver a intentar | `ended.back` |

### Mensajes de Windows, fuera de la ventana

| Texto | Cuándo o dónde | Nombre en el archivo |
|---|---|---|
| A esta PC le falta un componente de Windows que NX Assistance necesita: Microsoft Edge WebView2.<br><br>Descargalo de Microsoft, instalalo y volvé a abrir NX Assistance:<br>https://go.microsoft.com/fwlink/p/?LinkId=2124703 | La PC no tiene WebView2 | `native.noWebview` |
| NX Assistance tuvo un problema y se cerró. Volvé a abrirlo. | El programa se cerró por una falla | `native.crashed` |
