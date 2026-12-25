# Pruebas manuales pendientes

Comprobaciones que necesitan a una persona. Ninguna está hecha hasta que se marque.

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
  - **Qué hacer:** repetir en una PC con placa Intel y en otra con NVIDIA, porque solo se probó con AMD. Con una sesión en marcha (se puede hacer con las dos apps, desde la Tarea 12), confirmar que se usa el codificador de la placa (`kind()` es `Hardware`) y fijar una tasa baja, por ejemplo 1 Mb/s a 1080p. Reproducir un video con mucho movimiento a pantalla completa durante un minuto.
  - **Resultado esperado:** durante todo el minuto la imagen sigue avanzando, no aparece ningún error del codificador y no se cambia a software. `EncoderStalled` indicaría que la placa descarta imágenes para cumplir la tasa. `BadEncoderOutput` en las primeras imágenes indicaría que redondea los tiempos más de lo que se tolera (11 microsegundos). En cualquiera de los dos casos, anotar el modelo de la placa y la versión del controlador.

## Tarea 6: relé

- [ ] **Relé en un servidor real, con UDP bloqueado**
  - **Qué hacer:** hace falta un servidor (VPS) y un dominio. Seguir `deploy/README.md` hasta terminar sus comprobaciones. Después, en la PC del cliente, abrir "Windows Defender Firewall con seguridad avanzada" y crear una regla de salida que bloquee todo el protocolo UDP. Con las dos PC en conexiones a internet distintas, iniciar una sesión y usarla al menos 25 minutos (se puede hacer con las dos apps, desde la Tarea 12). Al terminar, borrar la regla. El tiempo importa: los permisos del relé vencen a los 5 y a los 10 minutos si la app no los renueva.
  - **Resultado esperado:** la sesión conecta y la PC del cliente informa que pasa por el relé (`relayed == true`). La imagen y el control se pueden usar durante los 25 minutos, sin que el retraso crezca ni se corte. Una pausa breve cada 2 minutos es la renovación de los permisos; anotarla si se nota. Con la regla borrada, una sesión nueva también conecta.
