---
id: prueba-dinamica
tipo: declaracion
capa: pieza
codigo: usuario/prueba-dinamica
depende_de: [comun, biblioteca, cargador-dinamico]
decisiones: [D-029, D-035, D-038]
errores: [E-470]
zonas_protegidas:
  - ruta: usuario/prueba-dinamica/biblioteca/src/main.rs#global_asm
    huella: ""
    motivo: "Las secuencias de TLS initial-exec y general-dynamic (con sus prefijos de relleno) y las funciones indirectas están escritas para que el enlazador produzca exactamente TPOFF64, DTPMOD64/DTPOFF64, JUMP_SLOT de __tls_get_addr e IRELATIVE; cambiarlas puede hacer que la prueba deje de ejercitar la reubicación que dice."
---

# prueba-dinamica

Biblioteca compartida (`libprueba.so`) y programa enlazado dinámicamente
contra ella (`prueba-dinamica.elf`), escritos el 2026-12-19 para probar el
cargador dinámico (`cargador-dinamico`). Los construye `construir.sh` y van
en el paquete de arranque; los arranca la sección «cargador dinámico» de
`inicio`.

## Qué hace y qué promete

### Construcción
- Cargo no produce bibliotecas compartidas para `x86_64-unknown-none` (el
  objetivo no tiene enlace dinámico). La biblioteca se compila como
  ejecutable sin entrada (`#![no_main]`) y su `build.rs` pide al enlazador
  `-shared -no-pie -soname=libprueba.so` con páginas de 4 KiB y segmentos
  separados. Solo usa `core`; su pánico es `ud2`. `construir.sh` la compila con
  `relocation-model=pic` ([E-470](../errores/E-470.md)).
- El programa usa la biblioteca de Nuvarok (`programa!`). Su `build.rs`
  enlaza con `-pie --dynamic-linker=cargador-dinamico.elf
  --allow-shlib-undefined` y la ruta de `libprueba.so`, que `construir.sh`
  da en `NUVAROK_LIBPRUEBA` (sin ella la construcción se detiene diciéndolo).
  `--allow-shlib-undefined` porque `__tls_get_addr` lo pone el cargador.
- Resultado: la biblioteca trae `RELATIVE`, `GLOB_DAT` (datos y funciones,
  propias y del programa), `DTPMOD64`, `DTPOFF64`, `TPOFF64`, `IRELATIVE` y
  un `JUMP_SLOT` (`__tls_get_addr`); el programa trae `PT_INTERP`,
  `DT_NEEDED libprueba.so`, `RELATIVE`, `GLOB_DAT` (incluida una función
  indirecta exportada) y un `JUMP_SLOT`; los dos, `DT_INIT_ARRAY`,
  `DT_FINI_ARRAY` y `PT_TLS`.

### Lo que comprueba el programa
Lo arranca `biblioteca::lanzar` con un canal de `papel::CANAL` («informe»). Por él manda
un mensaje `bien|nombre|detalle` o `FALLO|nombre|detalle` por comprobación:
arranque dinámico (`EntornoDinamico` presente); función de la biblioteca
(`GLOB_DAT`) y por la PLT (`JUMP_SLOT`); dato de la biblioteca cambiado por
su iniciador (5 en el archivo, 7 después); la biblioteca llama a una función
del programa; función indirecta oculta (`IRELATIVE`, 42) y exportada
(`STT_GNU_IFUNC`, 43); iniciadores en orden (la biblioteca 0, el programa
1); TLS del programa (local-exec, 0x1111) y de la biblioteca (initial-exec y
general-dynamic dan la misma dirección, 0x2222), los dos bajo el puntero de
hilo; TLS en un hilo nuevo (valores iniciales, dirección distinta, y el del
hilo principal no cambia); RELRO de solo lectura y texto de la biblioteca de
lectura y ejecución (`EspacioConsultar`). Después de `principal`, su
finalizador anota `fin programa` y el de la biblioteca `fin biblioteca`. El
código de salida es la cantidad de comprobaciones fallidas.

## Se toca libremente
Los textos de los mensajes y agregar comprobaciones, mientras `inicio` siga
entendiendo el formato `estado|nombre|detalle`.

## No tocar sin revisar
- `biblioteca/src/main.rs#global_asm`: ver la zona protegida.

## Dónde tener más cuidado
- Los nombres `cargador-dinamico.elf` y `libprueba.so` tienen que ser los
  del paquete de arranque (`construir.sh`): son los que quedan en
  `PT_INTERP` y `DT_NEEDED`.
- La biblioteca se construye antes que el programa.

## Pruebas
Esta pieza es la prueba de `cargador-dinamico`; la corre `inicio`.
