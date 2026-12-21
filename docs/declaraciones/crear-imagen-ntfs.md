---
id: crear-imagen-ntfs
tipo: declaracion
capa: pieza
codigo: herramientas/crear-imagen-ntfs
depende_de: [ntfs, comun]
decisiones: [D-011, D-012, D-029, D-035, D-038]
errores: [E-070, E-071]
zonas_protegidas: []
---

# crear-imagen-ntfs

Herramienta **del lado de Arch** (`herramientas/crear-imagen-ntfs`, crate
`crear-imagen-ntfs`), en Rust con `std`. **No entra a la imagen de Nuvarok**:
`construir.sh` la compila para la computadora anfitriona y la corre para
armar `NTFS.IMG`, la imagen NTFS de prueba que viaja en el paquete de
arranque. Es su propio espacio de trabajo (su `Cargo.toml` tiene
`[workspace]`) y se compila con `overflow-checks`, como el sistema. Depende de
[ntfs](ntfs.md) (la misma pieza que usa el sistema: su formateador y su
escritor) y de `comun`.

Esta máquina no tiene `mkntfs` ni `ntfs-3g`, así que la imagen **la hace la
misma pieza que luego la lee**: sirve para comprobar que la pieza se lee a sí
misma, no que Windows la lea. Compararla con un NTFS hecho por Windows queda
para cuando exista uno ([I-035](../investigacion/externa/I-035.md)).

## Qué hace y qué promete
Uso: `crear-imagen-ntfs <archivo de salida>`. Sale con 0 solo si todo lo de
abajo pasó; si no, con 1 y el detalle completo en la salida de error
([D-035](../decisiones/D-035.md)), y la construcción se detiene.

1. **La imagen.** Formatea 8 MiB en memoria (etiqueta `PRUEBA-NTFS`, clúster de
   4096, registro de 1024), crea el contenido conocido (el mismo que
   comprueba la sección `ntfs` de [inicio](inicio.md): `LEEME.TXT`, un
   directorio de nombre largo con `ñ` y `ú`, `lineas.txt`, un enlace duro,
   `VACIO.DAT`, `DISPERSO.BIN`, `Muchos` con 400 archivos, un flujo con
   nombre, un enlace simbólico, dos archivos que crecen a la vez y un archivo
   con 62 nombres), lo lee todo, lo revisa con `comprobar`, lo desmonta, lo
   monta de nuevo, lo lee y lo revisa otra vez, y escribe los bytes.
2. **Volúmenes al azar contra un modelo.** Tres volúmenes de 16 MiB
   (clúster de 4096, 512 y 1024; registro de 1024 y 4096), 2400 operaciones
   al azar cada uno (crear, escribir, truncar, renombrar encima de otro,
   borrar y leer en cuatro directorios, con nombres largos y en otras
   mayúsculas) comparadas con un modelo de mapas y vectores; cada 400 pasos
   se desmonta, se monta de nuevo, se revisa con `comprobar` y se compara todo
   el contenido y todos los listados.
3. **Volumen lleno.** Tres volúmenes de 4 MiB llenados con archivos grandes
   hasta `SinEspacio` y con archivos vacíos hasta agotar los registros: lo
   único que debe pasar es el error que corresponde, lo escrito a medias se
   lee igual, el volumen queda sano (`comprobar`), y al borrar todo vuelve a
   haber lugar.
4. **Robustez.** 600 copias de la imagen dañadas al azar (de 1 a 12 bytes en
   la MFT, en índices o en cualquier lugar), cada una montada de solo lectura
   y con escritura, recorrida entera (listar, buscar, atributos, flujos,
   leer), revisada, y con escrituras a ciegas encima; en un hilo con tiempo
   límite de 60 s. Lo exigido es que no haya pánico ni cuelgue: en el sistema
   un pánico aborta el servicio.
5. **La sección de pruebas de `inicio`.** Corre sobre la imagen recién hecha el
   mismo archivo `usuario/inicio/src/pruebas/ntfs.rs` que corre `inicio` en
   Nuvarok, con un `biblioteca` (`biblioteca-falsa/`) y un `informe`
   (`src/informe.rs`) mínimos que solo ofrecen lo que ese archivo usa.

## Se toca libremente
- El contenido de la imagen, los tamaños y la cantidad de pasos, mientras la
  sección de pruebas de `inicio` siga comprobando lo mismo que se crea.
- Las semillas y los pasos de las pruebas al azar (más pasos, más tiempo de
  construcción).

## No tocar sin revisar
Nada protegido. La imagen y la sección de `inicio` van de la mano: si cambia
lo que crea la herramienta, hay que cambiar `leer_conocidos` y lo que cuenta
`listar directorios` en `usuario/inicio/src/pruebas/ntfs.rs`.

## Dónde tener más cuidado
- `biblioteca-falsa` reemplaza a `biblioteca` solo para esa sección: si la
  sección usa algo más de `biblioteca`, hay que agregarlo allí.
- Lo que construye y lo que revisa viene de la misma pieza: un error de
  interpretación del formato que la pieza comparta consigo misma no lo ve
  nada de esto.

## Pruebas
Es una prueba en sí: cada `construir.sh` la corre. Tarda unos 15 segundos.
