---
id: compresion
tipo: declaracion
capa: pieza
codigo: usuario/compresion
depende_de: []
decisiones: [D-011, D-017, D-029]
errores: []
zonas_protegidas:
  - ruta: usuario/compresion/src/zstd.rs#bloque_comprimido
    huella: ""
    motivo: "De él dependen los archivos comprimidos de Btrfs y los paquetes: un índice mal tumba al programa o entrega datos cambiados."
  - ruta: usuario/compresion/src/zlib.rs#Inflador
    huella: ""
    motivo: "El mismo motivo, para deflate."
---

# compresion

Lo que comparten quienes descomprimen (`usuario/compresion`), sacado de
[btrfs](btrfs.md) el 2026-12-22 para no tenerlo dos veces. Lo usan btrfs y
[paquetes](paquetes.md).

## Qué hace y qué promete
- `zstd`: `marco` y `descomprimir` de una vez (lo de Btrfs, con el mismo resultado);
  `Cabecera`, `EstadoMarco` y `bloque_comprimido` para hacerlo en flujo. Sin diccionarios.
- `zlib`: `descomprimir` e `inflar` de una vez; `Inflador` por tramos. `adler32`.
- `xxhash`, y en `sumas` CRC-32 y CRC-64.

## Se toca libremente
El rendimiento, mientras den lo mismo.

## No tocar sin revisar
Las zonas del encabezado.

## Dónde tener más cuidado
Btrfs espera exactamente lo que daba antes: el límite de salida y los bytes usados.

## Pruebas
Las de [btrfs](btrfs.md) con compresión zstd y zlib, en [inicio](inicio.md).
