# Pruebas manuales pendientes

Comprobaciones que necesitan a una persona. Ninguna está hecha hasta que se marque.

## Primera prueba entre dos PC

Doce pasos, unos 40 minutos, en el orden que ahorra ir y venir. Con esto alcanza para saber si la aplicación sirve; lo que sigue más abajo es para después.

**Lo que hace falta:**

- El servidor andando, con las comprobaciones de [`deploy/README.md`](../deploy/README.md) hechas, o las de [`deploy/homelab/README.md`](../deploy/homelab/README.md).
- **La PC del cliente**: mejor una notebook, con wifi y teclado en español. Copiale solo `nx-client.exe`, de la carpeta `dist`.
- **Tu PC**: `nx-technician.exe`, de la misma carpeta, y tu clave de técnico.
- Las dos en la misma red y una al lado de la otra hasta el paso 10. Un teléfono que comparta internet para el 11.

Si algo no pasa como dice, anotá el paso, la hora y lo que se leía en cada pantalla, y seguí con el siguiente.

- [ ] **1. Abrir las dos** (4 min)
  - **Qué hacer:** abrí `nx-client.exe` en la PC del cliente. Como no está firmado, puede aparecer "Windows protegió su PC": tocá "Más información" y "Ejecutar de todas formas". Abrí `nx-technician.exe` en la tuya, igual, y pegá tu clave.
  - **Qué tiene que pasar:** la del cliente muestra un código de 12 números en unos segundos. La tuya pide el código del cliente.
- [ ] **2. Conectar** (3 min)
  - **Qué hacer:** escribí el código y tocá "Conectar". En la del cliente, tocá "Aceptar". Si Windows pregunta por el firewall en cualquiera de las dos, tocá "Cancelar" y anotalo.
  - **Qué tiene que pasar:** el cliente ve tu nombre antes de aceptar. En menos de 10 segundos ves su pantalla, nítida, y él ve un aviso con tu nombre y "Finalizar". Abajo de la imagen dice "Directa", los milisegundos y las imágenes por segundo: anotalos. "Por relé", acá y hasta el paso 10, es una falla: anotala.
- [ ] **3. Escribir** (3 min)
  - **Qué hacer:** desde tu PC, abrí el Bloc de notas del cliente y escribí `ñ Ñ á é ü ¿ @ # \ €`. Dejá apretada una letra dos segundos. Seleccioná con Mayús y las flechas, copiá con Ctrl+C y pegá con Ctrl+V. Arrastrá la ventana.
  - **Qué tiene que pasar:** sale lo mismo que con el teclado de esa PC. El mouse va donde lo llevás, sin sentirse pesado.
- [ ] **4. Alt+Tab y la tecla Windows** (3 min)
  - **Qué hacer:** hacé clic en la imagen y apretá Alt+Tab, la tecla Windows y Windows+E. Después hacé clic en otro programa de tu PC y repetilo.
  - **Qué tiene que pasar:** con la imagen activa actúan solo en la PC del cliente. Con otro programa adelante, solo en la tuya.
- [ ] **5. Windows+L con una tecla apretada** (3 min)
  - **Qué hacer:** hacé clic en el Bloc de notas del cliente, dejá apretada la `j` y, sin soltarla, apretá Windows+L en tu teclado. Mirá la PC del cliente. Soltá todo y volvé a entrar a tu PC. Hacé clic en el Bloc de notas del cliente y escribí unas letras; después, en un programa tuyo.
  - **Qué tiene que pasar:** se bloquea tu PC, no la del cliente, y ahí la fila de `j` deja de crecer. Al volver la sesión sigue, y en los dos lados sale solo lo que escribís: no quedó ninguna tecla apretada.
- [ ] **6. Una ventana de administrador** (4 min)
  - **Qué hacer:** en la PC del cliente, abrí otro Bloc de notas con "Ejecutar como administrador". Mirá tu pantalla antes de responder "Sí" en la del cliente. Después, desde la tuya, hacé clic en esa ventana y escribí. Por último, hacé clic en el Bloc de notas común.
  - **Qué tiene que pasar:** mientras Windows pregunta, leés "Pantalla protegida: el cliente debe responder en su PC". En la ventana de administrador no pasa nada y leés "Esta ventana requiere permisos de administrador". Los dos mensajes se van solos, y en el Bloc de notas común seguís escribiendo.
- [ ] **7. El aviso, y terminar desde el cliente** (4 min)
  - **Qué hacer:** con el mouse de la PC del cliente, arrastrá el aviso y tratá de sacarlo de la pantalla. Maximizá otra ventana. Hacé clic en el nombre del aviso y, desde tu PC, seguí escribiendo sin hacer clic en ningún lado. Después tocá "Finalizar" en el aviso.
  - **Qué tiene que pasar:** el aviso siempre se ve entero y encima de todo, y lo que escribís sigue llegando. Al finalizar, la imagen se va en el momento. El cliente lee "Finalizaste la sesión." y vos "El cliente finalizó la sesión.".
- [ ] **8. Un corte de 10 segundos** (3 min)
  - **Qué hacer:** pedí un código nuevo y conectate otra vez. En la PC del cliente, apagá el wifi, contá 10 y prendelo.
  - **Qué tiene que pasar:** los dos leen "Reintentando…" y vos no ves más la imagen vieja. Vuelve sola y "Directa", sin que el cliente acepte de nuevo, y podés seguir escribiendo. Anotá cuánto tardó.
- [ ] **9. Un corte de un minuto** (3 min)
  - **Qué hacer:** en la misma sesión, apagá el wifi de la PC del cliente un minuto entero y prendelo.
  - **Qué tiene que pasar:** a los 30 segundos terminan las dos. Vos leés "Se perdió la conexión con la PC del cliente." y él "Se perdió la conexión con el técnico. Revisá tu internet y pedí un código nuevo.". Al volver el wifi no vuelve la imagen, y con un código nuevo te podés conectar.
- [ ] **10. Suspender la PC del cliente** (4 min)
  - **Qué hacer:** con una sesión nueva, suspendela desde el menú Inicio. Al minuto, despertala y entrá.
  - **Qué tiene que pasar:** tu lado ya había terminado, igual que en el paso 9. El del cliente termina apenas despierta. En ningún momento volvés a ver su pantalla.
- [ ] **11. Dos redes, y el relé** (6 min)
  - **Qué hacer:** conectá la PC del cliente al internet del teléfono y empezá una sesión. Usala un minuto, mirá qué dice abajo y terminala. Ahora obligala a pasar por el relé: en la PC del cliente abrí PowerShell como administrador y pegá esto, con la carpeta donde está el programa:

    ```powershell
    New-NetFirewallRule -DisplayName 'Prueba NX' -Direction Outbound -Protocol UDP -Action Block -Program 'C:\carpeta\nx-client.exe'
    ```

    Empezá otra sesión y usala un par de minutos. Al terminar, borrá la regla:

    ```powershell
    Remove-NetFirewallRule -DisplayName 'Prueba NX'
    ```
  - **Qué tiene que pasar:** las dos sesiones conectan. La primera puede decir "Directa" o "Por relé", y las dos están bien; anotalo. La segunda dice "Por relé", y se puede trabajar aunque responda más lento.
- [ ] **12. Terminar desde tu lado, y que no quede nada** (2 min)
  - **Qué hacer:** con una sesión, tocá "Finalizar" en tu ventana. Cerrá las dos aplicaciones. En la PC del cliente, pegá `%TEMP%` en la barra del Explorador y buscá una carpeta `nx-assistance`. Usá un rato los dos teclados. Volvé a abrir la tuya.
  - **Qué tiene que pasar:** el cliente lee "El técnico finalizó la sesión.". La carpeta no está, y los teclados andan como siempre. Tu aplicación no vuelve a pedir la clave.

## Tarea 2: captura

- [ ] **Pantalla protegida con una ventana de autorización de Windows**
  - **Qué hacer:** con la captura en marcha (por ahora no hay un programa que la muestre; se puede hacer desde la app del cliente en la Tarea 11), abrir algo que pida permiso de administrador, por ejemplo "Ejecutar como administrador" sobre el Bloc de notas. Esperar unos segundos y responder "No". El control de cuentas debe estar en su nivel normal, que oscurece la pantalla.
  - **Resultado esperado:** al aparecer la ventana llega `Protected(true)` una sola vez. Al cerrarla llega `Protected(false)` una sola vez, en menos de medio segundo, y siguen las imágenes sin reiniciar la app.
- [ ] **Cambio de resolución durante la captura**
  - **Qué hacer:** con la captura en marcha, cambiar la resolución del monitor principal en Configuración y volver a la original.
  - **Resultado esperado:** en cada cambio llega `Resized` con el tamaño nuevo y las imágenes siguientes tienen ese tamaño. No llega `Protected` y la captura no se corta.
- [ ] **Monitor girado**
  - **Qué hacer:** con la captura en marcha, girar el monitor principal en Configuración, Pantalla, Orientación: "Vertical", "Horizontal (volteado)" y "Vertical (volteado)". En cada una, mover el mouse a las cuatro esquinas y al centro, y pasar por un texto y un enlace para que cambie el cursor. Volver a "Horizontal".
  - **Resultado esperado:** el técnico ve la imagen derecha, nunca de costado ni cabeza abajo. En los dos modos verticales llega `Resized` con el tamaño vertical (por ejemplo 720 × 1280). El cursor aparece derecho, en el mismo punto que en la PC del cliente y con la punta en el lugar correcto. Si la placa no puede girar la imagen, aparece el error `RotationUnsupported` en vez de una imagen de costado.

## Tarea 3: codificación

- [ ] **Codificación por hardware en placas Intel y NVIDIA**
  - **Qué hacer:** repetir en una PC con placa Intel y en otra con NVIDIA, porque solo se probó con AMD. Con una sesión en marcha (se puede hacer con las dos apps, desde la Tarea 12), confirmar que se usa el codificador de la placa (abajo de la imagen, en la del técnico, no dice "Por software") y fijar una tasa baja, por ejemplo 1 Mb/s a 1080p. Reproducir un video con mucho movimiento a pantalla completa durante un minuto.
  - **Resultado esperado:** durante todo el minuto la imagen sigue avanzando, no aparece ningún error del codificador y no se cambia a software. `EncoderStalled` indicaría que la placa descarta imágenes para cumplir la tasa. `BadEncoderOutput` en las primeras imágenes indicaría que redondea los tiempos más de lo que se tolera (11 microsegundos). En cualquiera de los dos casos, anotar el modelo de la placa y la versión del controlador.

## Tarea 6: relé

- [ ] **Relé en un servidor real, con UDP bloqueado**
  - **Qué hacer:** hace falta un servidor (VPS) y un dominio. Seguir `deploy/README.md` hasta terminar sus comprobaciones. Después, en la PC del cliente, abrir "Windows Defender Firewall con seguridad avanzada" y crear una regla de salida que bloquee todo el protocolo UDP. Con las dos PC en conexiones a internet distintas, iniciar una sesión y usarla al menos 25 minutos (se puede hacer con las dos apps, desde la Tarea 12). Al terminar, borrar la regla. El tiempo importa: los permisos del relé vencen a los 5 y a los 10 minutos si la app no los renueva.
  - **Resultado esperado:** la sesión conecta y la PC del cliente informa que pasa por el relé (`relayed == true`). La imagen y el control se pueden usar durante los 25 minutos, sin que el retraso crezca ni se corte. Una pausa breve cada 2 minutos es la renovación de los permisos; anotarla si se nota. Con la regla borrada, una sesión nueva también conecta.

## Tarea 9: mouse y teclado

Todas necesitan las dos apps (desde la Tarea 12) y dos PC, con una sesión en marcha y permiso de control.

- [ ] **Letras y símbolos de un teclado español**
  - **Qué hacer:** con la distribución "Español" en las dos PC, abrir el Bloc de notas en la del cliente y escribir desde la del técnico `ñ`, `Ñ`, `á`, `ü`, `¿`, `@`, `#`, `\` y `€`. Seleccionar el texto con Mayús y las flechas, copiarlo con Ctrl+C y pegarlo con Ctrl+V. Dejar apretada una letra un par de segundos.
  - **Resultado esperado:** aparece lo mismo que si se pulsaran esas teclas en la PC del cliente, y la letra se repite hasta soltarla. Al terminar no queda ninguna tecla apretada: en la PC del cliente, un clic en un enlace lo abre como siempre.
- [ ] **Alt+Tab y la tecla Windows**
  - **Qué hacer:** con el visor en primer plano, pulsar Alt+Tab, la tecla Windows y Windows+E. Después hacer clic en otro programa de la PC del técnico y repetirlo.
  - **Resultado esperado:** con el visor en primer plano actúan solo en la PC del cliente. Con otro programa delante actúan solo en la del técnico, como siempre.
- [ ] **Teclas con un código especial**
  - **Qué hacer:** desde la PC del técnico pulsar Impr Pant, Bloq Num, Pausa e Intro del teclado numérico. Con Bloq Num activado y desactivado, pulsar 8 y 2 del teclado numérico en el Bloc de notas. Con Bloq Num activado, escribir allí unas letras, mantener apretada Mayús y pulsar 4 del teclado numérico; hacer lo mismo con un teclado conectado a la PC del cliente.
  - **Resultado esperado:** Impr Pant abre el recorte de pantalla (o copia la pantalla, según la configuración) en la PC del cliente. Bloq Num cambia allí el teclado numérico: con él escribe 8 y 2, y sin él mueve el cursor. Pausa no cambia Bloq Num. Intro baja de línea. Mayús con el 4 hace lo mismo que con el teclado conectado a la PC del cliente: el cursor va a la izquierda, sin escribir un 4 ni seleccionar nada.
- [ ] **Clic con otra escala de Windows**
  - **Qué hacer:** en la PC del cliente, en Configuración, Sistema, Pantalla, poner la escala del monitor principal en 125 % y después en 150 %. En cada una, hacer clic desde la PC del técnico en botones pequeños cerca de las cuatro esquinas, arrastrar una ventana y soltarla fuera de la imagen. Llevar el mouse a los cuatro bordes. Volver a la escala original. Repetir con un segundo monitor a la izquierda del principal.
  - **Resultado esperado:** cada clic cae donde el técnico lo ve, con un píxel de diferencia como máximo, y el mouse llega a los bordes (una barra de tareas oculta aparece). La ventana arrastrada se suelta. Con dos monitores, todo sigue ocurriendo en el principal.
- [ ] **Botones invertidos**
  - **Qué hacer:** en la PC del cliente, en Configuración, Bluetooth y dispositivos, Mouse, elegir "Derecho" como botón principal. Desde la del técnico, hacer clic con cada botón sobre un archivo. Volver a "Izquierdo".
  - **Resultado esperado:** el botón principal del técnico selecciona el archivo y el otro abre el menú, igual que con los botones sin invertir.
- [ ] **Ventana de un administrador**
  - **Qué hacer:** en la PC del cliente, abrir el Bloc de notas con "Ejecutar como administrador". Desde la del técnico, hacer clic en esa ventana, girar la rueda sobre ella y, con ella en primer plano, escribir. Después hacer clic en otra ventana común y volver a escribir. Por último, dejar apretada Ctrl desde la PC del técnico sobre una ventana común, traer al frente la del administrador desde la del cliente, soltar Ctrl y volver a la ventana común. Además, desde la PC del técnico, empezar a arrastrar en una ventana común, soltar sobre la del administrador y volver a la común sin hacer clic: una vez con el botón principal y otra con el derecho.
  - **Resultado esperado:** sobre la ventana del administrador no pasa nada, y el técnico ve una sola vez "Esta ventana requiere permisos de administrador". El aviso desaparece solo, en menos de medio segundo, al llevar el mouse o el primer plano a otra ventana (el que se haya usado; si se hizo clic en ella y también se escribió, hacen falta los dos). Al volver a la ventana común, Ctrl no queda apretada en la PC del cliente. Si se vuelve haciendo clic en ella desde la PC del técnico, ese primer clic todavía cuenta como Ctrl+clic, porque hasta entonces Windows no deja soltarla: no es una falla. Los siguientes son normales. Después de arrastrar con cualquiera de los dos botones, al volver a la ventana común no queda ningún botón apretado (mover el mouse no selecciona ni arrastra nada) y no se abre ningún menú solo.
- [ ] **Autorización de Windows y pantalla de bloqueo**
  - **Qué hacer:** desde la PC del técnico, escribir "Bloc de notas" en el menú Inicio y pulsar Ctrl+Mayús+Intro, que lo abre como administrador. Con la ventana de autorización a la vista, mover el mouse, hacer clic y escribir. Responder "No" en la PC del cliente y, sin tocar nada más, escribir allí unas letras. Repetirlo terminando la sesión mientras la ventana está a la vista. Repetir con Windows+L en la PC del cliente, y volver a entrar.
  - **Resultado esperado:** mientras dura, lo que hace el técnico no tiene efecto y ve el mismo aviso. Al volver al escritorio, el aviso desaparece solo en menos de medio segundo y el control sigue funcionando sin reiniciar la sesión. Desde ese momento no queda ninguna tecla apretada en la PC del cliente, tampoco si la sesión ya terminó: las letras salen en minúscula y no actúan como atajos.

## Tarea 10: calidad y cursor

Necesitan las dos apps (desde la Tarea 12) y dos PC.

- [ ] **El cursor del técnico**
  - **Qué hacer:** con permiso de control, pasar el mouse por un texto, un enlace, el borde de una ventana y una ventana ocupada de la PC del cliente. Escribir unas letras en el Bloc de notas sin mover el mouse. Dejar el mouse quieto sobre la imagen y mover el de la PC del cliente. Sacarlo de la imagen. Repetirlo sin permiso de control, con la ventana del visor a pantalla completa y pequeña, y con la escala de Windows del técnico en 100 % y en 150 %.
  - **Resultado esperado:** el cursor toma la forma del de la PC del cliente y se mueve sin retraso, con la punta donde caen los clics. Mientras el técnico lo mueve nunca se ven dos. Al escribir desaparece, como allí. Si lo mueve la persona del cliente, o si el técnico no tiene control o está fuera de la imagen, se ve dibujado donde está allí. Su tamaño acompaña al de la imagen. Donde no entraría entero en la imagen, y fuera de ella aunque se esté arrastrando, es la flecha normal de Windows.
- [ ] **Una red lenta**
  - **Qué hacer:** limitar la conexión de una de las dos PC a 1 Mbps y después a 2,5. En la PC del cliente, desplazar una página larga durante unos 5 segundos y detenerse; hacer lo mismo con una que tenga algo pequeño que se mueva siempre, como un círculo de carga o un anuncio, y con una que tenga un video en una parte; reproducir un video a pantalla completa; escribir en el Bloc de notas.
  - **Resultado esperado:** mientras la página se desplaza la imagen pierde nitidez pero avanza, y al detenerse el texto vuelve a verse nítido, también si en la página queda algo moviéndose, en menos de un segundo. Con un video que esa red no pueda llevar, el texto puede perder nitidez otra vez uno o dos segundos después, y se queda así mientras dure el video, salvo por un intento de volver a verlo nítido a los 30 segundos y otros cada vez más separados: en cada uno la imagen va a saltos uno o dos segundos. Con un video que sí pueda llevar, algunas páginas con más animaciones tardan hasta 30 segundos en verse nítidas. Al cambiar no hay un parpadeo negro ni un salto de la imagen, y el mouse sigue cayendo en su sitio. Al escribir, el texto nunca pierde nitidez.

## Tarea 11: app del cliente

Las que dicen "con una sesión" necesitan las dos apps (desde la Tarea 12) y dos PC, con permiso de control.

- [ ] **Una PC donde nadie instaló nada**
  - **Qué hacer:** copiar solo `nx-client.exe` a una PC con Windows recién instalado y abrirlo con doble clic. Abrirlo otra vez sin cerrar el primero. Cerrarlo. Repetir en una PC con una edición "N" de Windows.
  - **Resultado esperado:** abre y muestra un código. El segundo doble clic trae al frente la ventana que ya estaba, con el mismo código. Al cerrar no queda la carpeta `%TEMP%\nx-assistance`. En la edición "N" se espera que no abra, porque le falta `mfplat.dll`: anotar qué mensaje aparece.
- [ ] **El aviso, con el mouse**
  - **Qué hacer:** con una sesión, arrastrar el aviso desde el nombre con el mouse de la PC del cliente, también más allá de los bordes. Escribir en el Bloc de notas desde la PC del técnico, hacer clic en el nombre del aviso y seguir escribiendo sin hacer clic en otro lugar. Pulsar "Finalizar" en el aviso.
  - **Resultado esperado:** el aviso sigue al mouse y nunca sale de la pantalla. Después del clic en él, lo que se escribe sigue llegando al Bloc de notas. "Finalizar" termina la sesión.
- [ ] **El Administrador de tareas sobre el aviso**
  - **Qué hacer:** con una sesión, abrir el Administrador de tareas en la PC del cliente y activar "Siempre visible" en su configuración. Llevarlo encima del aviso. Con él ahí, abrir "Ejecutar nueva tarea". Arrastrar el aviso para que quede debajo. Después maximizarlo.
  - **Resultado esperado:** en un segundo el aviso se va a un lugar libre y se queda ahí, también con el diálogo abierto. No se lo puede dejar debajo. Con el Administrador maximizado, a los 10 segundos la sesión termina y se lee "Cerramos la conexión porque no se pudo mostrar el aviso de que alguien está conectado."
- [ ] **Autorización de Windows y pantalla de bloqueo con el aviso**
  - **Qué hacer:** con una sesión, abrir algo que pida permiso de administrador y esperar 15 segundos antes de responder "No". Pulsar Windows+L, esperar 15 segundos y volver a entrar.
  - **Resultado esperado:** la sesión sigue, y al volver al escritorio el aviso está a la vista.
- [ ] **Cambios de pantalla con el aviso**
  - **Qué hacer:** con una sesión y el aviso en la esquina inferior derecha, cambiar la resolución y la escala (125 % y 150 %), mover la barra de tareas a otro borde si se puede, conectar y quitar un segundo monitor y crear otro escritorio virtual (Windows+Ctrl+D).
  - **Resultado esperado:** en un segundo el aviso está entero en el monitor principal, con el texto y el botón del tamaño que corresponde. Se ve en todos los escritorios virtuales.
- [ ] **Apagar con una sesión**
  - **Qué hacer:** con una sesión, dejar apretada Mayús desde la PC del técnico y apagar la PC del cliente desde el menú Inicio. Repetir cerrando la sesión de Windows y volver a entrar.
  - **Resultado esperado:** Windows no pregunta por NX Assistance ni se demora más de unos segundos. El técnico ve que terminó el cliente, y no una conexión perdida. Al volver a entrar no queda ninguna tecla apretada.
- [ ] **Suspender con un código a la vista**
  - **Qué hacer:** con un código a la vista, suspender la PC. Reanudarla a los dos minutos. Repetir reanudándola a los 15.
  - **Resultado esperado:** a los dos minutos, la cuenta descontó el tiempo suspendido, o hay un código nuevo. A los 15 no se ve el código vencido: dice que venció, o que no hay conexión y después aparece uno nuevo.
- [ ] **Lector de pantalla, contraste alto y texto grande**
  - **Qué hacer:** con el Narrador, oír el código y responder un pedido de conexión solo con el teclado. Activar un tema de contraste. Poner el tamaño del texto de Windows en 200 %.
  - **Resultado esperado:** el Narrador lee el código cifra por cifra, no lee la cuenta regresiva a cada segundo y anuncia el pedido con el nombre del técnico. Con contraste alto se distinguen los botones y las casillas. Con el texto al 200 % no se corta nada y el código sigue en una línea.
- [ ] **Permiso del firewall**
  - **Qué hacer:** en la primera sesión con una PC en otra red, y en otra dentro de la misma red, mirar si Windows pregunta por el firewall en la PC del cliente. Responder "Cancelar".
  - **Resultado esperado:** la sesión conecta igual. Anotar si apareció la pregunta, porque confundiría a la persona.
- [ ] **Partes de Windows que se ponen sobre el aviso**
  - **Qué hacer:** con una sesión, con permiso de control y alguien frente a la PC del cliente, abrir allí la Vista de tareas (Windows+Tab), el panel de emojis (Windows+.) y el historial del portapapeles (Windows+V), y dejar abierto cada uno 15 segundos.
  - **Resultado esperado:** la sesión no termina sola por creer que algo tapa el aviso. Al cerrarlos, el aviso está a la vista.
- [ ] **La Lupa y el aviso**
  - **Qué hacer:** con una sesión, con permiso de control y alguien frente a la PC del cliente, ampliar la pantalla con la Lupa (Windows y +) desde la PC del técnico y recorrerla con el mouse.
  - **Resultado esperado:** anotar si se puede dejar el aviso fuera de la vista de la persona mientras el técnico trabaja en otra parte, y durante cuánto tiempo.

## Tarea 12: app del técnico

Necesitan las dos apps y dos PC, con permiso de control salvo donde se dice otra cosa. Hasta ahora las dos apps se probaron juntas en una sola PC, con una imagen de prueba y sin tocar el mouse ni el teclado de verdad.

- [ ] **Una sesión entera entre dos PC**
  - **Qué hacer:** con el servidor publicado, abrir la app del cliente en una PC y la del técnico en otra. La primera vez, cargar la clave de técnico. Dictar el código, aceptar, trabajar unos minutos en la PC del cliente (abrir programas, escribir, arrastrar ventanas) y pulsar "Finalizar" en la del técnico. Repetir y terminar desde la del cliente. Repetir con las dos PC en la misma red, en redes distintas y con una de ellas conectada al teléfono.
  - **Resultado esperado:** se ve la pantalla real del cliente y se controla. La barra dice "Directa" o "Por relé", los milisegundos y las imágenes por segundo. Cada lado lee quién terminó. Al volver a abrir la app del técnico no pide la clave.
- [ ] **Teclas que Windows o el navegador se guardan**
  - **Qué hacer:** hacer clic en la imagen y pulsar Alt+Tab, la tecla Windows sola, Alt+F4 sobre un Bloc de notas del cliente, F5, Ctrl+W, Alt+Izquierda y Ctrl+rueda. Con un teclado español en las dos PC, escribir `@`, `#`, `\` y `€` con AltGr. Con Bloq Num activado, pulsar Mayús con cada tecla del teclado numérico. Mantener Mayús apretada y girar la rueda.
  - **Resultado esperado:** todo pasa en la PC del cliente y nada en la del técnico: la ventana de NX Assistance no se cierra, no se recarga y no cambia de tamaño. Los símbolos salen como en el teclado, y después de AltGr no queda Ctrl apretada.
- [ ] **El teclado vuelve a ser del técnico**
  - **Qué hacer:** con una sesión, hacer clic en la barra de abajo y pulsar Alt+Tab y la tecla Windows. Volver a la imagen, apretar Ctrl y, sin soltarla, hacer clic con el mouse en otro programa del técnico; soltar Ctrl y escribir allí. Con la imagen activa pulsar Windows+L, volver a entrar y escribir, primero en la imagen y después en otro programa. Lo mismo con Ctrl+Alt+Supr y "Cancelar". Terminar la sesión con una tecla apretada. Mirar también si el teclado responde con la demora de siempre en los otros programas.
  - **Resultado esperado:** fuera de la imagen el teclado actúa solo en la PC del técnico. Windows+L y Ctrl+Alt+Supr son siempre de la PC del técnico. En ningún caso queda una tecla apretada en ninguna de las dos PC. Después de terminar, el teclado funciona como antes de abrir la app.
- [ ] **Los avisos de la sesión**
  - **Qué hacer:** con una sesión, abrir en la PC del cliente algo que pida permiso de administrador, y después hacer clic desde la del técnico en una ventana abierta como administrador.
  - **Resultado esperado:** debajo de la imagen, sin taparla, se lee "Pantalla protegida: el cliente debe responder en su PC" y después "Esta ventana requiere permisos de administrador". Cada uno se va solo cuando deja de ser cierto.
- [ ] **Cortes**
  - **Qué hacer:** desconectar la red del técnico mientras espera que el cliente acepte y volver a conectarla a los 10 segundos.
  - **Resultado esperado:** el pedido sigue y se puede aceptar. Los cortes con la sesión empezada están en la Tarea 13.
- [ ] **Clave de otro usuario de Windows**
  - **Qué hacer:** con la clave ya guardada, abrir la app con otro usuario de Windows de la misma PC. Con el primero, pulsar "Cambiar clave" y cargar una inventada; conectar.
  - **Resultado esperado:** el otro usuario no tiene clave y la app se la pide. Con la inventada se lee "Tu clave de técnico no es válida. Revisala." y se puede cargar otra.
- [ ] **Dos sesiones a la vez**
  - **Qué hacer:** abrir la app del técnico dos veces y conectar cada una con un cliente distinto. Escribir en una y en otra. Cerrar una sola.
  - **Resultado esperado:** cada ventana controla solo su PC, y lo que se escribe llega solo a la que está al frente. La otra sigue. Al cerrar las dos no queda la carpeta `%TEMP%\nx-assistance-technician`.
- [ ] **Texto grande, contraste alto y ventana chica**
  - **Qué hacer:** en la PC del técnico, poner el tamaño del texto de Windows en 200 %, activar un tema de contraste y achicar la ventana todo lo que deje. Usar la app solo con el teclado y el Narrador hasta empezar una sesión.
  - **Resultado esperado:** no se corta nada que haga falta, el código entra en una línea y "Finalizar" está siempre a la vista. El Narrador lee los errores cuando aparecen.

## Tarea 13: volver después de un corte

Necesitan las dos apps y dos PC, con permiso de control. Hasta ahora los cortes se hicieron en una sola PC, con una red simulada.

- [ ] **Suspender la PC del cliente**
  - **Qué hacer:** con una sesión, suspender la PC del cliente y reanudarla a los 10 segundos. Repetir reanudándola a los 60.
  - **Resultado esperado:** a los 10 segundos la sesión vuelve sola, sin que la persona acepte otra vez. A los 60, la del técnico ya terminó con "Se perdió la conexión con la PC del cliente." y la del cliente termina apenas se reanuda, con "Se perdió la conexión con el técnico. Revisá tu internet y pedí un código nuevo.", sin volver a mostrar la pantalla en ningún momento.
- [ ] **Suspender la PC del técnico**
  - **Qué hacer:** lo mismo con la PC del técnico, con una tecla apretada en la imagen al suspenderla.
  - **Resultado esperado:** igual que antes, cambiando los lados. En la PC del cliente no queda ninguna tecla apretada.
- [ ] **Cortar la red de verdad**
  - **Qué hacer:** con una sesión, desconectar la red del cliente 10 segundos y volver a conectarla; repetir con la del técnico. Repetir con un minuto. Pasar la PC del cliente del cable al wifi, o al teléfono, sin terminar la sesión.
  - **Resultado esperado:** en unos segundos el técnico lee "Se cortó la conexión. Reintentando…" en el lugar de la imagen, y el cliente "Se cortó la conexión con (nombre). Reintentando…", con el aviso siempre a la vista. Con 10 segundos, y al cambiar de red, vuelve sola y lo que se escribe sigue llegando al mismo programa. Con un minuto terminan los dos. Anotar cuánto tarda en volver.
- [ ] **Terminar durante un corte**
  - **Qué hacer:** desconectar la red del técnico y, mientras se lee "Reintentando…", pulsar "Finalizar" en el aviso del cliente. Volver a conectarla. Repetir al revés, y cerrando la ventana del técnico.
  - **Resultado esperado:** el que lo pulsa termina en el momento. El otro lee quién terminó si su red vuelve antes de los 30 segundos, o que se perdió la conexión. Nunca vuelve la imagen.
- [ ] **Falla de la placa de video**
  - **Qué hacer:** con una sesión, reiniciar el controlador de video de la PC del cliente (Windows+Ctrl+Mayús+B, desde esa PC). Si se puede, actualizar el controlador durante otra sesión.
  - **Resultado esperado:** la imagen se detiene uno o pocos segundos y sigue, sin que termine la sesión.
