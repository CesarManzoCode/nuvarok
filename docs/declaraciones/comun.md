---
id: comun
tipo: declaracion
capa: base
codigo: comun/
depende_de: []
decisiones: [D-011, D-029, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: comun/src/fuente.rs#glifos
    huella: ""
    motivo: "Tipografía propia: el cargador, el núcleo y el pánico dependen de que la geometría (8×16, línea base en la fila 12) no cambie."
  - ruta: comun/src/texto.rs#Consola
    huella: ""
    motivo: "La usan el cargador, el núcleo y el pánico sin candados ni memoria dinámica."
---

# comun

Código que comparten el cargador, el núcleo y los programas. Esta declaración
cubre `fuente`, `texto`, `elf` y `nombres`. `arranque` y `llamadas` están
declaradas con el núcleo (ver `nucleo`).

## Qué hace y qué promete

### `fuente`
Tipografía de mapa de bits propia de 8×16, dibujada glifo por glifo. Cubre
ASCII imprimible, Latin-1 (`0xA0`–`0xFF`), unos pocos signos más (— – • … → ←)
y un recuadro como glifo de reemplazo. Los acentos se componen al compilar
sobre la letra base. Trazos de 1 píxel; mayúsculas de 10 píxeles; descendentes
bajo la línea base.

### `texto`
Dibuja texto sobre un framebuffer lineal sin memoria dinámica ni candados.
- `Lienzo`: framebuffer y color RGB convertido a su formato (RGB, BGR o
  máscaras). Todo el `unsafe` es escribir píxeles dentro de límites comprobados.
- `Consola`: rejilla de celdas en un búfer del dueño, con región
  (fila inicial y filas), escala 1 a 4, cursor, colores, `\n`, `\r`, `\t`,
  retroceso, desplazamiento y `escribir_en`. El desplazamiento mueve celdas en
  memoria y dibuja solo las que cambian; nunca lee el framebuffer.
- Secuencias de color: `ESC[n m` con 0, 30–37, 40–47, 90–97, 100–107, 39 y 49.
- `Consola::reconstruir` retoma el cursor de `EstadoConsola` sobre el mismo
  framebuffer. La pantalla no se toca, pero las celdas empiezan vacías: lo
  escrito antes se ve hasta que el texto nuevo o un desplazamiento lo cubre.

### `elf`
Lee ELF64 little-endian para x86_64 sin memoria dinámica. `Elf::leer` valida
todos los límites antes de dar nada; después ningún acceso puede salirse del
archivo. Da cabeceras de programa y de sección, `simbolo_en`, las reubicaciones
de las secciones RELA que se cargan en memoria, el punto de entrada y el
tamaño de la imagen.

### `nombres`
Traduce nombres de símbolos de Rust (esquema «legacy» y esquema v0) a forma
legible escribiendo en un `core::fmt::Write`. Si no reconoce el formato, escribe
el nombre tal cual.

## Se toca libremente
- Los dibujos de glifos, mientras sigan en la geometría de 8×16.
- La implementación interna de cada módulo, mientras la API pública no cambie.

## No tocar sin revisar
- `comun/src/fuente.rs#glifos`: la geometría que usan todas las pantallas.
- `comun/src/texto.rs#Consola`: se usa también en el pánico, donde no hay
  candados ni memoria dinámica.

## Dónde tener más cuidado
- `Lienzo::nuevo` es `unsafe`: la dirección debe cubrir `Pantalla.tamano` bytes
  mapeados con escritura.
- Los píxeles son de 4 bytes en los tres formatos.
- El esquema v0 de `nombres` solo cubre rutas, genéricos y tipos sencillos;
  lo demás se escribe sin traducir.
- Convención de llamada: un valor de éxito en `rax` nunca usa el bit 63; lo
  que puede ocupar los 64 bits vuelve en `rdx` con `rax = 0` (E-017). Toda
  propiedad numérica mide 8 bytes y la interfaz lo dice en cada una (E-018).

## Pruebas
Las comprobaciones automáticas están apagadas ([D-038](../decisiones/D-038.md)).
La prueba real es arrancar: el cargador y el núcleo muestran texto con acentos y
colores, y el pánico muestra la cadena de llamadas con nombres legibles.
