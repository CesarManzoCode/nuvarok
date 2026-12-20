---
id: hibernar
tipo: declaracion
capa: pieza
codigo: usuario/hibernar
depende_de: [comun, biblioteca, disco, hibernacion, llamadas, programas]
decisiones: [D-011, D-012, D-021, D-029, D-031, D-035, D-045]
errores: [E-047, E-048]
zonas_protegidas:
  - ruta: usuario/hibernar/src/main.rs#escribir_imagen
    huella: ""
    motivo: "Lo único del servicio que escribe en un disco. Solo escribe en la partición de tipo `GUID_PARTICION` que halló `buscar` (`Objetivo::particion`, que el servicio de disco comprueba contra la partición), en este orden: firma vieja borrada con FUA, índice y datos, vaciado, encabezado, vaciado, relectura. Cambiar el orden puede dejar una imagen a medias con firma válida, que el cargador restauraría."
  - ruta: usuario/hibernar/src/main.rs#cancelar
    huella: ""
    motivo: "Tras un fallo con la imagen tomada: borra la firma si ya se pidió escribir el encabezado, cancela y descongela. Si no se borra la firma, el próximo arranque restaura una imagen vieja sobre un sistema que siguió andando; si no se cancela, los procesos quedan congelados hasta que este servicio muera."
  - ruta: usuario/hibernar/src/main.rs#buscar
    huella: ""
    motivo: "Decide en qué partición se escribe: solo una entrada de la GPT con el GUID de tipo de hibernación de Nuvarok, en un disco ATA del servicio de disco. Aflojarla puede escribir la imagen sobre los datos de otra partición."
---

# hibernar

El programa que escribe la imagen de hibernación (S4) en el disco y entra a
S4: servicio `hibernar` (`usuario/hibernar`, crate `hibernar`, programa
`\NUVAROK\PROGRAMAS\HIBERNAR.ELF`, que el cargador entrega a `inicio` como
`hibernar.elf`), con la biblioteca de su protocolo y su cliente
(`hibernar::Cliente`). Es la parte de modo usuario de la
[hibernacion](hibernacion.md): el núcleo toma la instantánea, este servicio
decide dónde y la escribe por el servicio [disco](disco.md), y el cargador la
restaura ([D-021](../decisiones/D-021.md), [D-031](../decisiones/D-031.md)).
Investigación: [I-024](../investigacion/externa/I-024.md). Código propio, sin
copiar nada de otro sistema ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)). Fecha: 2026-12-20.

## Qué hace y qué promete

### Arranque
Lo lanza `inicio` con `biblioteca::lanzar` y le entrega (`hibernar::entrega`):
- `papel::CANAL` `hibernar`: el canal de control, su primer cliente; el único
  que puede usar `NO_CONGELAR`.
- `papel::RECURSO` `hibernacion`: un recurso con la parte `Hibernacion`.
- `papel::CANAL` `disco`: una conexión **con todos los derechos** con el
  servicio [disco](disco.md).

Si falta alguno escribe en pantalla qué falta y termina con `-NoEncontrado`.
Reserva un búfer de 4 MiB (`Memoria` mapeada) para pasar la imagen del núcleo
al disco sin copiarla por mensajes; si no puede, lo dice y termina.

### Protocolo (`lib.rs`, por canal con `CanalLlamar`)
Petición de 16 bytes (`orden: u32`, `a: u32`, `b: u64`, a veces una manija),
respuesta de 16 bytes (`resultado: i64` = 0 o `-(Error)`, `valor: u64`) más
los extra; little endian.
- `BUSCAR` → `Particion` (160 bytes: disco, índice, sector, discos
  revisados, LBA primero y último, capacidad, otras particiones de
  hibernación halladas, modelo del disco y nombre de la partición), o
  `NoEncontrado`. Solo lee.
- `HIBERNAR` → busca la partición; sin ella responde `NoEncontrado` **sin
  tocar nada** (ni el núcleo ni ningún disco). Con ella responde 0
  («aceptada») y **después** hiberna. Responde antes a propósito: quien la
  pidió (por ejemplo [politica-energia](politica-energia.md)) debe seguir
  leyendo sus eventos de energía para dar su conformidad al aviso
  `SUSPENDIENDO` del núcleo; si esperara la respuesta, la preparación
  vencería su plazo. El resultado final queda en `ESTADO` y, si falla, en
  pantalla.
- `ESTADO` → `Estado` (80 bytes): fase actual, fase en que falló la última,
  último resultado (0, `-(Error)` o 1 = restaurada), hibernaciones pedidas,
  intentadas y restauradas, bytes escritos, identificador de la última
  imagen, procesos sin congelar y si tiene conexión con el disco.
- `NO_CONGELAR` con la manija de un proceso (`LEER`): ese proceso no se
  congela al preparar la instantánea. Para el proceso que corre el servicio
  de disco (el `anfitrion`, si el disco va dentro de uno, con lo que `usb` y
  `red` tampoco se congelan). Solo por la conexión de
  control (`SinDerechos` si no); otro tipo de objeto, `TipoIncorrecto`; el
  mismo proceso dos veces cuenta una; hasta `MAX_PROCESOS_HIBERNACION` (32).
  Devuelve cuántos hay.
- `CONECTAR` con el extremo de un canal: otra conexión (sin `NO_CONGELAR`).
  Hasta 8 conexiones.
Una orden que necesita manija sin ella, o al revés, da `ArgumentoInvalido`;
una desconocida, `NoSoportado`.

### Buscar (`buscar`)
Pide al servicio de disco la lista de discos y, de cada disco ATA, su tabla
GPT; toma la primera entrada cuyo tipo es `comun::hibernacion::GUID_PARTICION`
(`944A6696-5FF2-49A1-98E2-418D2834A387`) y cuenta las demás. Capacidad =
sectores de la partición × sector lógico del disco. Un disco cuya tabla no se
puede leer se anota en pantalla y se sigue con los demás. **Ninguna otra
partición se escribe jamás**: toda escritura va por
`Objetivo::particion(disco, índice)` y el servicio de disco la comprueba
contra los límites de esa partición.

### Hibernar (orden de la declaración [hibernacion](hibernacion.md))
1. `HibernacionPreparar` con la capacidad de la partición y las manijas de
   `NO_CONGELAR`. El núcleo nunca congela a quien llama.
   - Error: nada se escribió y el núcleo ya descongeló todo; se anota y se
     muestra.
   - `RESTAURADA`: la máquina volvió desde la imagen; lo dice en pantalla en
     verde (procesos e hilos que estaban congelados), cuenta una
     restauración y no escribe nada.
   - `TOMADA`: muestra el tamaño, las páginas, lo congelado y el tiempo con
     las CPU detenidas, y sigue.
2. Comprueba que el sector del disco sea potencia de dos y no mayor que una
   página, y que la imagen quepa.
3. Borra la firma vieja: escribe la página 0 de la partición en ceros con
   FUA. Desde aquí ni una imagen vieja ni una a medias tienen firma.
4. Lee la imagen con `HibernacionLeer` desde la página 1, en tramos de hasta
   4 MiB al búfer, y la escribe con `ESCRIBIR_MEMORIA` (DMA directo desde
   el búfer) en el mismo desplazamiento de la partición. Vacía la caché del
   disco (`VACIAR`).
5. Lee la página 0, la valida con `Encabezado::validar` (firma, versión, CRC,
   cuentas, que quepa) y comprueba que sea la de esta instantánea
   (identificador y tamaño); la escribe y vacía otra vez.
6. Vuelve a leer la página 0 del disco y la compara byte a byte.
7. `HibernacionTerminar(ENTRAR)`. Si vuelve, falló.

**Ante cualquier falla después de `TOMADA`** (`cancelar`): si ya pidió escribir
el encabezado, escribe la página 0 en ceros con FUA y vacía; llama
`HibernacionTerminar(CANCELAR)` (libera la imagen y descongela todo); y
escribe en pantalla, en rojo, el error completo ([D-035](../decisiones/D-035.md)):
el paso, la operación con sus valores (bytes, desplazamiento), el error con su
nombre, la partición (disco, índice, LBA, sector, tamaño), la imagen, lo
escrito, y los últimos errores del disco (`ERRORES` del servicio de disco).
Si no se pudo borrar la firma o no se pudo cancelar, lo dice aparte con lo que
eso significa. Si el servicio muere con la imagen tomada, el núcleo la
cancela solo (ver [hibernacion](hibernacion.md)).

### Ciclo
Un solo hilo con `ObjetoEsperarVarios` sobre cada conexión. Mientras hiberna
no atiende a nadie. Un error inesperado de la espera se escribe y se
reintenta a los 100 ms. Nunca termina por su cuenta.

## Se toca libremente
- Los textos de pantalla y `fase::nombre`.
- `BUFER` (múltiplo de página), `MAX_CLIENTES`, `PETICIONES_POR_VUELTA`,
  `ESPERA_DISCO` y `ESPERA_RESPUESTA`.
- Agregar órdenes al final del protocolo sin cambiar las que hay.

## No tocar sin revisar
- `main.rs#escribir_imagen`: ver la zona protegida. El orden es el de
  `comun::hibernacion` (datos primero, vaciado, encabezado al final) con un
  paso más al principio (la firma vieja fuera).
- `main.rs#cancelar`: ver la zona protegida.
- `main.rs#buscar`: ver la zona protegida.
- Las formas de `Particion` y `Estado` (tamaños comprobados al compilar) y
  los números de `orden`: los comparten el servicio, `inicio` y
  `politica-energia`.

## Dónde tener más cuidado
- **En la máquina de César no hay partición de hibernación de Nuvarok.**
  Hasta que César cree una, `HIBERNAR` responde `NoEncontrado` y nada se
  escribe. El servicio nunca crea particiones ni toca la tabla.
- **El disco después de restaurar.** El firmware dejó el controlador AHCI
  reiniciado (o como él lo usó); el servicio de disco está suscrito a los
  eventos de energía y, al recibir `REANUDADO`, comprueba el controlador y lo
  vuelve a tomar si no conserva lo que se le programó (ver
  [disco](disco.md), [E-048](../errores/E-048.md)). `hibernar` no espera nada
  de él después de restaurar: el programa que lo pide ya corre en el sistema
  restaurado y ve el resultado en `ESTADO` (`restauradas`).
- **Quién no se congela.** El núcleo congela todo proceso salvo este y los de
  `NO_CONGELAR`. Se nombra el proceso que **de verdad corre el servicio de
  disco** (`inicio` lo toma del reparto de manejadores): el suyo si va como
  programa propio, o el `anfitrion` si el disco comparte grupo de aislamiento
  con otros manejadores, y entonces `usb` y `red`, que van en el mismo
  proceso, tampoco se congelan mientras se escribe la imagen
  ([E-047](../errores/E-047.md)). Si el disco necesitara otro proceso para
  escribir (por ejemplo el administrador), la escritura se trabaría hasta su
  plazo (120 s por pedido) y se cancelaría. Hoy el disco escribe sin pedir
  nada a nadie.
- **Mientras hiberna, el ciclo está detenido**; una segunda orden espera.
- **La imagen es la memoria tal cual** (sin compresión ni cifrado): la
  partición debe medir al menos la memoria en uso más el índice.
- **No probado en la máquina real**: no hay partición donde probarlo.

## Pruebas
Las comprobaciones automáticas vienen apagadas
([D-038](../decisiones/D-038.md)). `inicio`, sección «hibernación: servicio
hibernar (sin hibernar ni escribir)» (`usuario/inicio/src/pruebas/hibernar.rs`,
ver [inicio](inicio.md)), **no hiberna ni escribe en ningún disco**:
- lanza el servicio con el recurso y una conexión con escritura con el disco,
  y le pasa a `NO_CONGELAR` dos veces el proceso que corre el servicio de disco
  (el del reparto de manejadores: el `anfitrion` si el disco va en uno; debe
  quedar 1);
- `BUSCAR`: dice si halló la partición (con todos sus datos) o que no hay;
- sin partición, `HIBERNAR` debe responder `NoEncontrado`, sin un solo sector
  escrito en ningún disco (cuentas del servicio de disco antes y después), sin
  instantánea en el núcleo (`HibernacionLeer` da `EstadoIncorrecto`) y sin
  intento en `ESTADO`; con partición no se pide (la máquina se apagaría);
- `ESTADO` en reposo, con disco y un proceso sin congelar;
- abre otra conexión y se la da a `politica-energia` (`HIBERNADOR`), cuyo
  `ESTADO_SUSPENSION` sigue en 3.

Por probar en la máquina real cuando exista la partición: una hibernación
completa (botón, tapa o `ACCION(SUSPENDER)` con `ESTADO_SUSPENSION` = 4) y su
restauración.
