---
id: cinta
tipo: declaracion
capa: pieza
codigo: usuario/cinta
depende_de: [scsi, controlador]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# cinta

## Qué hace y qué promete
Cintas por SSC sobre cualquier `Ejecutor`: límites y tamaño de bloque,
protección, compresión, cargar, expulsar, bloquear, rebobinar, posición, ir,
saltar, marcas, borrar y particiones al ir; lectura que distingue marca, fin de
datos y bloque largo; escritura que avisa del fin del medio; cifrado de la
unidad; cambiadores SMC (inventario, etiquetas, mover, intercambiar, colocar); y
TapeAlert con la petición de limpieza. `particiones` dice en cuántas está cortada la cinta y
`particionar` la corta de nuevo, que borra todo (2026-12-27, escrito, sin compilar ni probar). La clave se borra del búfer de la orden.
La usan [disco](disco.md) (`Cliente::cinta`, `Cliente::cambiador`) y las órdenes
`cinta` y `cambiador` del [interprete](interprete.md). Fuentes: I-104 e
[I-129](../investigacion/externa/I-129.md).

Quien la use tiene que llamar `fijar_bloque` antes de leer o escribir: la pieza supone bloques
variables hasta entonces, sin preguntar a la unidad.

## Se toca libremente
Textos de las alertas y plazos.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
`leer` y `escribir`: la posición de la cinta cambia aunque fallen. No se
repiten solas tras una «atención».

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con un aparato.

## Lo que falta
- Dar el tamaño de una sola partición en las unidades viejas (DDS) que traen menos lugares
  para tamaños que particiones: `NoSoportado`.
- Atributos del cartucho (MAM) y densidades.
- Pedir la limpieza al cambiador: se mueve la cinta de limpieza con `mover`.
- Volver a posicionar tras una suspensión o un reinicio: la pieza no guarda la
  posición; quien la use la pide antes y vuelve con `ir`.
- Un cambiador cuyo inventario no quepa en 16 MiB de respuesta.
