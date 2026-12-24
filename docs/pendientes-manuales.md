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
