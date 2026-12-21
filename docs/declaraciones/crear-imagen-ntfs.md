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
Uso: `crear-imagen-ntfs <archivo de salida>`. **Solo genera la imagen; no corre
ninguna prueba** (César prohibió correr pruebas al construir). Sale con 0 si
armó la imagen y la escribió; si algo falla (la pieza `ntfs` devuelve un
error al formatear, montar o escribir), sale con 1 y el detalle completo en la
salida de error ([D-035](../decisiones/D-035.md)), y la construcción se
detiene.

Formatea 8 MiB en memoria (etiqueta `PRUEBA-NTFS`, clúster de 4096, registro
de 1024), monta, crea el contenido conocido, desmonta con `en_aparato` y
escribe los bytes. El contenido (el mismo que comprueba la sección `ntfs` de
[inicio](inicio.md)): `LEEME.TXT`, un directorio de nombre largo con `ñ` y `ú`,
`lineas.txt`, un enlace duro, `VACIO.DAT`, `DISPERSO.BIN`, `Muchos` con 400
archivos, un flujo con nombre, un enlace simbólico, dos archivos que crecen a
la vez y un archivo con 62 nombres.

Todas las comprobaciones (revisar con `comprobar`, volver a montar y leer, el
modelo al azar, el volumen lleno, la robustez ante bytes dañados) viven solo en
la sección `ntfs` de [inicio](inicio.md), que corre en la máquina de César.

## Se toca libremente
- El contenido de la imagen y los tamaños, mientras la sección de pruebas de
  `inicio` siga comprobando lo mismo que se crea.

## No tocar sin revisar
Nada protegido. La imagen y la sección de `inicio` van de la mano: si cambia
lo que crea la herramienta, hay que cambiar `leer_conocidos` y lo que cuenta
`listar directorios` en `usuario/inicio/src/pruebas/ntfs.rs`.

## Dónde tener más cuidado
- La imagen la hace la misma pieza que luego la lee: un error de
  interpretación del formato que la pieza comparta consigo misma no lo ve
  nada de esto.
- No agregar pruebas aquí: la herramienta no corre nada más que lo necesario
  para generar la imagen.

## Pruebas
Ninguna: cada `construir.sh` la compila y la corre solo para generar la
imagen.
