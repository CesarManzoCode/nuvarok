---
id: consola
tipo: declaracion
capa: base
codigo: nucleo/src/consola/
depende_de: [comun, sinc, cpu, registro, reloj]
decisiones: [D-011, D-029, D-035]
errores: [E-218, E-273, E-433]
zonas_protegidas:
  - ruta: nucleo/src/consola/serie.rs
    huella: ""
    motivo: "Secuencia de registros del UART 16550 y detección de COM1: un cambio puede dejar el puerto mudo o colgar la espera."
---

# consola

Texto del núcleo sobre el framebuffer temprano y el puerto serie COM1.
Investigación base: [I-007](../investigacion/externa/I-007.md) (partes 4 y 5) e
[I-006](../investigacion/externa/I-006.md) (partes 1 y 9).

## Qué hace y qué promete

- Escribe texto en la pantalla (`InfoArranque.pantalla_virtual`, ya mapeada con
  combinación de escrituras por el cargador) y, a la vez, en COM1 si existe.
  El dibujo es el de `comun::texto`, el mismo del cargador.
- Continúa donde dejó el cargador (`InfoArranque.consola`), nunca dentro de la
  barra ni fuera de la rejilla.
- Las dos primeras filas son de la barra de mediciones (`FILAS_BARRA`) y no se
  desplazan. `barra_escribir` dibuja en ellas sin mover el cursor.
- Sin memoria dinámica en ningún camino: las celdas viven en un búfer estático
  para hasta 240 × 67 celdas (1920 × 1080 con escala 1). Una pantalla mayor
  sube la escala hasta que quepa. El texto que dejó el cargador no está en las
  celdas, así que desaparece de la pantalla cuando el desplazamiento lo redibuja.
- Entiende las secuencias de `comun::texto` (colores, mover, borrar, cursor
  visible); el puerto serie las recibe tal cual y el registro del núcleo no. La
  posición 1;1 es la primera celda debajo de la barra, y ninguna secuencia la toca.
- Todo pasa por un solo `Candado`; la pantalla y el puerto serie reciben
  exactamente el mismo texto en el mismo orden.
- COM1: 115200 baudios 8N1, por sondeo. Detección por registro de borrador y
  por bucle interno. Cada espera tiene un tope de intentos; si se agota, el
  puerto se desactiva solo y no vuelve a frenar a nadie. `\n` sale como `\r\n`.
- Si no hay pantalla utilizable o no hay UART, la parte que falta se omite en
  silencio; la otra sigue funcionando.

### Interfaz (`crate::consola`)

| Elemento | Qué hace |
|---|---|
| `iniciar(&InfoArranque)` | Lee `escala` y `serie`, detecta COM1, arma la consola |
| `escribir(&str)` | Pantalla y serie |
| `mensaje(&str)` | Un mensaje del núcleo: va en sus propios renglones, por encima de lo que un programa tenga a medio escribir (E-273) |
| `escribir_de(hilo, &str, completa)` | Lo que escribe un hilo de un programa; si son líneas completas y otro hilo, del mismo programa o de otro, dejó algo a medias, van por encima (E-433) |
| `escribir_fmt(fmt::Arguments)` | Igual, con formato; el candado se toma una sola vez |
| `barra_escribir(fila, texto, frente, fondo)` | Fila 0 o 1 de la barra; recorta al ancho y rellena con el fondo; solo pantalla |
| `dimensiones() -> Option<(columnas, filas)>` | Rejilla total, incluida la barra |
| `tamano_texto()` | Columnas y filas donde se escribe, sin la barra (`ConsolaInfo`) |
| `serie_activa() -> bool` | Si COM1 quedó activo |
| `modo_panico()` | Toma la consola aunque otra CPU detenida tuviera el candado |
| `limpiar_para_panico()` | Fondo azul oscuro, texto blanco brillante, cursor arriba del área de texto; apaga el cursor visible y el invertido que dejó un programa |
| `rgb(r, g, b) -> Color`, `Color`, `FILAS_BARRA` | Ayudas para quien dibuja en la barra |

Opciones que lee (ver la declaración `registro`): `escala=2`, `serie=no`.

### Reglas

- No imprimir con esta consola desde dentro de un `Display` que ya se esté
  imprimiendo con ella: el candado no es recursivo.
- Orden de candados: el del registro se toma antes que el de la consola; la
  consola no llama al registro.
- `modo_panico` solo se llama con las demás CPU detenidas.

- `pantalla_firmware() -> Option<Pantalla>`: el framebuffer del GOP, para que
  `aparatos` lo entregue con `PantallaObtener`.
- `ceder_pantalla()`: un programa tomó la pantalla; desde ahí la consola y la
  barra no dibujan, el texto sigue entrando a las celdas y todo sigue por el
  puerto serie y el registro.
- Para el depurador del núcleo (declaración `depurador`):
  `serie_presente()` (copia sin candado de si COM1 está activo),
  `serie_recibir() -> Option<u8>` y `serie_enviar_crudo(&[u8])` (bytes crudos
  sin candado, con el mismo tope de espera; `serie::recibir` y
  `serie::enviar_crudo` no cambian la secuencia de detección),
  `reservar_serie(bool)` (con el depurador remoto la consola deja de escribir
  en el serie; la pantalla y el registro siguen; `limpiar_para_panico` lo
  devuelve, la pantalla de fallos siempre sale por el serie) y
  `tomar_para_depurador(espera_ns) -> Option<ConsolaDepurador>` (toma la
  consola con espera acotada por el TSC, sin esperar si esta misma CPU la
  tiene; mientras la tiene dibuja aunque un programa tuviera la pantalla y al
  soltarla se la devuelve).
- `recuperar_pantalla()`: el programa la soltó; la consola redibuja toda su
  región desde las celdas (con lo escrito mientras no la tenía) y la barra
  vuelve (E-014). `limpiar_para_panico` también la recupera: la pantalla de
  fallos siempre se dibuja (D-035).
- `cambiar_superficie(Option<Lienzo>) -> bool`: desde ahora se ve otra
  superficie (`PantallaCambiar`, o `None` para la del firmware, que también se
  pone al volver de hibernar). Con la pantalla cedida solo la recuerda y la
  adopta al recuperarla, en la pantalla de fallos o para el depurador; si no,
  redibuja allí lo último escrito (`comun::texto::Consola::cambiar_lienzo`).
  `cabe_texto(ancho, alto)` dice si una superficie alcanza para la consola.

## Se toca libremente
Los cuerpos de las funciones, el aspecto de la barra y el de la pantalla de
pánico, mientras se cumplan las promesas de arriba.

## No tocar sin revisar
- `nucleo/src/consola/serie.rs`: la secuencia de registros del 16550
  (borrador, divisor, FCR, bucle interno, MCR) y los topes de espera. Un orden
  distinto puede dejar el puerto sin detectar en la máquina real, o una espera
  sin tope que cuelgue el núcleo si el puerto no existe.

## Dónde tener más cuidado
- Sin UART el bus devuelve `0xFF`: el estado «THR vacío» parece cierto aunque
  nada salga. Por eso la detección va primero y la espera tiene tope.
- La base `0x3F8` no está confirmada en la placa de César
  ([I-007](../investigacion/externa/I-007.md), «Por investigar»).
- Un fallo en el pánico: lo que una CPU detenida dejó a medias en la pantalla
  puede verse mal; el estado en sí siempre se puede seguir usando.

## Pruebas
Prueba real en la máquina de César (arranque desde USB): el texto del cargador
sigue en la misma posición; la barra no se desplaza; con un cable serie, los
mismos mensajes salen por COM1; en el pánico la pantalla se pone azul y se
muestra el estado completo.
