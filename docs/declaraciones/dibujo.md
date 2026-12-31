---
id: dibujo
tipo: declaracion
capa: pieza
codigo: usuario/dibujo
depende_de: [comun, biblioteca]
decisiones: [D-015, D-019, D-029, D-063, D-065]
errores: [E-445, E-451, E-456, E-459, E-472, E-477, E-482]
zonas_protegidas:
  - ruta: usuario/dibujo/src/lib.rs#mezclar_opaco
    huella: ""
    motivo: "Tiene que dar los mismos píxeles que mezclar sobre algo opaco: el escritorio usa una u otra según el camino y repintar una zona debe dejarla igual."
---

# dibujo

## Qué hace y qué promete
Dibujo por el procesador sobre píxeles ARGB (alfa sin premultiplicar), para el
escritorio y los programas con ventana. Todo se recorta a la imagen y a la
zona de recorte; nada dibuja fuera.

- `Lienzo`: poner, llenar (mezclando), rectángulos y marcos redondos con borde
  suavizado y texto con la fuente 8×16 a escala entera.
- `efectos`: degradados tramados, marco con degradado, copiar imágenes con
  opacidad y esquinas redondas, sombra suave (se calcula una vez y se pone
  alrededor, no debajo), desenfoque en caja.
- `rejilla` (cada renglón tiene un número que no cambia al desplazarse, `linea`, y `texto_en` da lo que dice): el único emulador de terminal del sistema, con las secuencias de
  xterm que describe `entorno::terminal` (pantalla alterna, regiones, 256
  colores y directo, atributos, anchos dobles, líneas, consultas, ratón, foco,
  pegado), 2000 renglones pasados y cambio de tamaño que no pierde lo escrito.
  Lo que no entiende lo descarta entero. Lo que hay que mandarle al programa
  sale de `respuestas`, `raton`, `rueda`, `foco` y `pegado`. Con `con_espejo`
  repite la pantalla en quien solo entiende las secuencias de la consola del
  núcleo (`tomar_espejo`): lo que ella hace igual va tal cual y lo demás se
  repinta con sus 16 colores.

  Colores y consultas `OSC`, subrayados con estilo y color, protocolo de teclado de kitty, imágenes (protocolo de kitty y
  sixel), enlaces, portapapeles, avisos, carpeta actual y marcas de orden. Lo que puede hacer un programa va en
  `capacidades` y de fábrica viene apagado (probado en la máquina real (dicho por César el 2026-12-29)).
- `degradados` (lineales, radiales y cónicos), `formas` (esquinas de cualquier potencia, bordes por lado), `sombras` (de
  fuera, de dentro y resplandor), `borroso`, `filtros`, `vidrios`, `imagenes` (escalar y copiar) y `transiciones` (entre dos
  imágenes, para los fondos) (2026-12-29).
- `borroso`: `Difusa` guarda lo difuminado reducido (1, 2 o 4) y lo amplía al leer cada renglón; `Cristalero` reduce, difumina
  y ajusta por separado. Las variantes de `vidrios` que son suaves se hacen sobre lo reducido.
- `cuadrilla`: los hilos que ayudan a dibujar. Reparte un trabajo entre dos tercios de los procesadores y no vuelve hasta
  acabarlo; con poco trabajo, u ocupada, lo hace quien llama. `Lienzo::tira` es un lienzo de solo unos renglones de la imagen.
  Mientras se mide anota lo que trabaja, tarda en empezar y espera cada hilo (`nota::REPARTO`; probado en la máquina real el 2026-12-30).

Los hilos, lo reducido y las tablas de curvas y degradados ([E-451](../errores/E-451.md)):
probado en la máquina real (dicho por César el 2026-12-29).

`mezclar_renglon`, `tenir_renglon` y `opaco` recorren los píxeles de a cuatro
o más con SSE2 en ensamblador, con los mismos resultados que `mezclar_opaco`
(2026-12-23; escrito, sin probar en la máquina real). Por usar registros
vectoriales, este crate no se enlaza en programas que corran programas de Linux.

Solo aritmética entera (el objetivo no tiene coma flotante de hardware). Sobre
un color o una imagen de un solo color, sombra aparte, las operaciones son
exactas.

## Se toca libremente
El aspecto de la sombra, el tamaño del desenfoque, la paleta y cómo se dibujan
los adornos de una celda.

## No tocar sin revisar
- `mezclar_opaco`: mismos píxeles que `mezclar` sobre algo opaco (`mezclar` lo
  usa en ese caso) y que las pasadas SSE2 de `sse.rs`.

## Dónde tener más cuidado
- `aplicaciones` toma por colores propios los de una celda vacía, y cuenta con
  que `Rejilla::desplazar` positivo va hacia lo pasado.
- Las firmas de `Lienzo`, `Rect` y `Rejilla` las usan el escritorio, los
  programas y `sistema`.
- El espejo tiene que mover el cursor de la consola de forma relativa en la
  pantalla principal: la consola trae texto anterior que la rejilla no tiene.
- Los bucles van por renglón y no reservan memoria: corren en cada cuadro.
- `Cristalero::reducir` exige que la zona quepa en la imagen y esté en la cuadrícula (`Difusa::cuadrada`); si no cabe, da `false`.
- Lo que se reparte con `Prestado` solo se lee: ni clonar un `Rc` ni tomar un `RefCell` desde una tira.
- Se compila sin comprobar desbordes de enteros (`Cargo.toml`); los índices sí se comprueban.

## Pruebas
Sección `escritorio` de `inicio`: compara `mezclar_opaco` con `mezclar`,
comprueba píxeles de formas, degradado, sombra y desenfoque, y la rejilla
(texto, colores, historia y cambio de tamaño).
