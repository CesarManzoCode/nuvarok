---
id: disco
tipo: declaracion
capa: pieza
codigo: usuario/disco
depende_de: [comun, biblioteca, administrador, aparatos, programas, llamadas]
decisiones: [D-011, D-012, D-021, D-029, D-031, D-035, D-045]
errores: [E-045, E-046, E-048, E-150]
zonas_protegidas:
  - ruta: usuario/disco/src/servicio.rs#escribir_sectores
    huella: ""
    motivo: "Con `transferir_fijada` (cuando escribe) es lo único del servicio que manda una orden de escritura a un disco. Comprueba antes que la conexión no sea de solo lectura y que el pedido cabe en el disco o en la partición. Aflojarla deja a un cliente sin derecho escribir en el disco, o fuera de su partición."
  - ruta: usuario/disco/src/ahci.rs#abrir
    huella: ""
    motivo: "Orden de puesta en marcha del controlador: traspaso BIOS/SO, reinicio, memoria DMA dada al controlador antes de arrancar cada puerto, bus maestro encendido solo con el dominio DMA creado, y GHC.IE al final. Un orden distinto hace que el controlador escriba por DMA en memoria que no se le dio."
  - ruta: usuario/disco/src/ahci.rs#correr
    huella: ""
    motivo: "Emisión de órdenes, espera con plazo, detección de errores y recuperación con COMRESET con todo el detalle de registros en pantalla (D-035). Un error mal tratado deja el puerto detenido o repite una escritura sin saberlo."
  - ruta: usuario/disco/src/ahci.rs#reanudar
    huella: ""
    motivo: "Vuelve a tomar un controlador que dormió o se restauró de una hibernación, sobre la memoria de DMA que ya tenía fijada. Conserva el orden de `abrir` (los puertos se detienen antes de reiniciar el controlador y no vuelven a arrancar hasta tener su lista de comandos y sus FIS recibidos) y comprueba con IDENTIFY que el disco del puerto es el mismo: si la comparación se afloja, un disco cambiado mientras no se miraba se usaría con la tabla de particiones y los datos del anterior."
  - ruta: usuario/disco/src/ahci.rs#configuracion_perdida
    huella: ""
    motivo: "Lo único que impide dar por terminada una orden en vuelo cuando el controlador se reinició (dormir, hibernar): un controlador reiniciado deja `CI` en 0, que se parece a «terminó». Compara `GHC.AE`, `CLB` y `FB` con lo programado en cada vuelta de `correr`. Quitar la comprobación devuelve datos de un búfer que el disco no llenó como si se hubieran leído."
  - ruta: usuario/disco/src/ahci.rs#disposicion-dma
    huella: ""
    motivo: "Disposición del bloque DMA de cada puerto (lista de órdenes, FIS recibido, 32 tablas de órdenes, búfer de 64 KiB): sus desplazamientos cumplen las alineaciones que exige AHCI (1 KiB, 256 B, 128 B) y el servicio los usa para armar las tablas."
---

# disco

Manejador de disco SATA de modo usuario (`usuario/disco`, crate `disco`,
programa `disco.elf` del paquete de arranque): el controlador AHCI y sus
discos, la tabla de particiones GPT y el servicio `disco` por canal. Como
todo manejador vive en modo usuario
([D-021](../decisiones/D-021.md), [D-031](../decisiones/D-031.md)) sobre los
mecanismos de [aparatos](aparatos.md) (BAR, dominio DMA con IOMMU, bus
maestro, interrupciones). Investigación: [I-026](../investigacion/externa/I-026.md).
El código es propio, sin copiar nada de otro sistema
([D-011](../decisiones/D-011.md)).

## Qué hace y qué promete

### Arranque
Todo el servicio es la función de biblioteca `disco::servir(canal,
administrador) -> i64` (`manejador.rs`); no vuelve mientras el servicio viva y,
si no puede arrancar, escribe el fallo completo y devuelve `-(Error)`. La
llama `main.rs` (el programa `disco.elf`) o, cuando los aparatos del servicio
comparten grupo de aislamiento con los de otro manejador, el
[anfitrion](anfitrion.md), que lo corre en un hilo ([E-045](../errores/E-045.md),
[E-046](../errores/E-046.md)). `disco::usa` dice qué aparatos maneja (los
controladores SATA con interfaz AHCI que el administrador conoce); la usa el
anfitrión para saber qué grupos toca.

Como programa propio lo lanza `inicio` con `biblioteca::lanzar` y le entrega
dos canales: `papel::CANAL` `disco` (donde atiende) y `papel::CANAL`
`administrador` (una conexión con el [administrador](administrador.md), abierta
con `conectar_canal`). Si falta alguno, `main.rs` escribe qué faltó y termina.
En el anfitrión recibe esos dos canales de él (la conexión con el
administrador, abierta con `conectar_canal_mismo_dueno`). Pide la lista
de aparatos, se queda con los de clase 0x01, subclase 0x06 e interfaz 0x01
(AHCI) que no están entregados y los obtiene por su nombre. Un controlador que
no se puede obtener (`Ocupado`, `SinDerechos`) o abrir queda anotado con su
error completo en pantalla y el resto sigue. Solo se manejan controladores
AHCI y discos ATA; los demás (ATAPI, otras interfaces) se listan sin tocarlos.
No toca ningún controlador que nadie le haya entregado.

### Controlador (`ahci.rs`, `Controlador::abrir`)
1. Mapea el BAR de AHCI (`AparatoBar`) y crea el dominio DMA con IOMMU
   (`AparatoDominioDma`); enciende el bus maestro solo después.
2. Activa AHCI (`GHC.AE`), hace el traspaso BIOS/SO (`CAP2.BOH`, `BOHC`) con
   plazo y reinicia el controlador (`GHC.HR`).
3. Elige la interrupción: MSI-X, si no MSI, si no línea, si no sondeo.
4. Detiene cada puerto del `PI` y le lanza COMRESET, todos antes de esperar a
   ninguno (2026-12-23): los 400 ms que se le dan a un puerto vacío corren a la
   vez y no uno tras otro. Con arranque escalonado (`CAP.SSS`) van de uno en
   uno, para no encender los discos juntos. Después, por cada puerto con un
   dispositivo presente (`SSTS.DET` = 3) y la firma de ATA, le da su memoria
   DMA contigua, arranca `FRE` y `ST`, y lo identifica con IDENTIFY DEVICE. Si
   el enlace no sube se escribe lo que falló.
5. Al final enciende `GHC.IE`.

Memoria DMA de cada puerto: un bloque contiguo de 0x51000 bytes (lista de
órdenes 1 KiB en 0, FIS recibido en 0x400, 32 tablas de 0x2000 bytes desde
0x1000 y un búfer de 64 KiB en 0x41000), fijado en el dominio DMA del
controlador. Con la IOMMU el controlador solo alcanza lo que el dominio fijó.

### Reanudar (`ahci.rs`, `Controlador::reanudar`) y energía (`servicio.rs`)
El servicio se suscribe a los eventos de energía con
`biblioteca::energia::oyente("disco")` (una central por proceso: si corre en el
[anfitrion](anfitrion.md) la comparte con los demás manejadores) y observa su
evento en el mismo puerto de las conexiones. Lo recibe de `inicio` como un
recurso de energía en su mensaje inicial (`papel::RECURSO`, nombre `energia`);
sin él corre igual, lo dice en pantalla y no sabrá cuándo reanudar.
- **`SUSPENDIENDO`** (el sistema va a dormir, S3, o a tomar la instantánea de
  la hibernación, S4: el núcleo lo avisa en los dos casos): el hilo del servicio manda las
  órdenes de a una, así que no hay ninguna a medias (los pedidos pendientes aún
  no llegaron al disco); a cada disco al que se escribió
  desde el último vaciado le manda FLUSH CACHE EXT (dormir puede cortarle la
  corriente), anota el resultado en su registro y da la conformidad (el núcleo
  espera 5 s la de todo el proceso: un vaciado más largo cancela la suspensión
  o la hibernación, que es lo correcto). Un fallo del vaciado se muestra
  completo y no impide la conformidad. Sin escrituras desde el último vaciado
  (el caso de las pruebas, que solo leen) no manda nada al disco.
- **`REANUDADO`** (despertó de S3 o de S4, o se canceló una suspensión o una
  hibernación; el servicio no sabe cuál): por cada controlador
  1. vuelve a pedir el bus maestro y mira que ABAR responda (si no, error
     completo con el registro de comando PCI: la decodificación de memoria la
     enciende el núcleo);
  2. comprueba que conserva lo programado: `GHC.AE` e `IE`, y en cada puerto
     `CLB` y `FB` iguales a su memoria de DMA y `ST`, `FRE`, `CR` y `FR`
     encendidos;
  3. si algo falta, **vuelve a tomarlo** con los pasos de `abrir` sobre la
     memoria que ya tenía fijada en el dominio de DMA (no se vuelve a pedir al
     administrador): detiene los puertos, traspaso del firmware, reinicio
     (`GHC.HR`) y `AE`; en cada puerto `COMRESET`, enlace, firma de ATA,
     lista de comandos y FIS recibidos, arranque, e IDENTIFY, que debe dar el
     mismo modelo, serie y capacidad (un disco distinto deja el puerto caído
     con el error completo);
  4. pide la interrupción otra vez siempre (el aparato pierde su MSI con el
     reinicio) y enciende `GHC.IE`.
  Lo que pasó queda en el registro de cada disco (`ERRORES`) y en las notas de
  su controlador; si hubo que volver a tomarlo o falló, también completo en
  pantalla. Si el controlador no vuelve, sus puertos quedan caídos y cada
  pedido da `Hardware` con el detalle en pantalla.
- **Lo que estaba en curso.** `correr` mira `GHC.AE`, `CLB` y `FB` antes de
  emitir y en cada vuelta de espera: si el controlador perdió su
  configuración con la orden en vuelo (la instantánea de la hibernación se
  tomó con una orden en curso, o el controlador se reinició con una orden
  puesta), devuelve error en vez de darla por terminada, la recuperación
  (`recuperar`) vuelve a dar la lista de comandos y los FIS recibidos
  (`reasegurar_configuracion`) y la orden se repite de a una, sin cola, como
  con cualquier otro error.
- **`ENERGIA`**: devuelve `biblioteca::energia::InformeEnergia` (40 bytes tras
  la `Respuesta`): si está suscrito, cuántas suspensiones y reanudaciones
  recibió, cuántas veces volvió a tomar sus controladores y cuántas no pudo.
  Lo usa la sección de pruebas de `inicio`.

### Fijar memoria de los clientes (`fijacion.rs`, [E-150](../errores/E-150.md))
El hilo del servicio nunca fija memoria ajena: esa llamada espera a que las
páginas estén, y pueden depender de este disco (un respaldo, o un paginador como
`archivos`) o no llegar nunca. `por_memoria` comprueba el pedido, lo deja
pendiente en su conexión y lo pone en la cola de los hilos de fijación; cuando
uno termina, avisa con un paquete de usuario al puerto y `transferir_fijada`
vuelve a comprobar derechos, disco y rango, transfiere y responde. Se crea un
hilo cuando hay más trabajos que hilos libres, hasta 64; uno detenido solo se
gasta a sí mismo, y ninguno se une al terminar el servicio.
- **Orden.** Dentro de una conexión, un pedido espera a los anteriores sin
  hacer con los que se pisa (mismos sectores y alguno escribe; una escritura al
  disco entero antes de uno por partición), y `VACIAR` espera a las escrituras
  anteriores de ese disco. Lo demás pasa: quien provee la memoria de un pedido
  puede leer por la misma conexión. Lo que espera se guarda (el contenido de un
  `ESCRIBIR` incluido), hasta 16 por conexión; el siguiente da `Ocupado`.
- **Cliente que se va.** Sus pendientes no se hacen; lo que se estaba fijando
  se suelta al volver.
- **Reanudar.** Las fijaciones son del dominio DMA, que se conserva al volver a
  tomar el controlador; la transferencia la hace después el mismo hilo que
  reanuda.

### Órdenes
- Una orden a la vez por puerto, desde un solo hilo. Las lecturas y escrituras usan READ/WRITE FPDMA QUEUED (NCQ)
  cuando el disco lo declara, en tandas de hasta la profundidad de su cola
  (≤ 32 etiquetas), y READ/WRITE DMA EXT si no. `FUA` pide WRITE FPDMA con
  FUA (o WRITE DMA FUA EXT) y no pasa por la caché de escritura del disco.
- Cada orden lleva hasta `MAX_SECTORES_ORDEN` (2048) sectores y las tablas de
  PRD parten el pedido en tramos de a lo más 4 MiB; un pedido se parte en
  tantas órdenes como haga falta.
- `vaciar` manda FLUSH CACHE EXT (plazo de 60 s). Quien escribe sin `FUA` y
  quiere que quede en el medio llama a `vaciar` al final.
- Espera con plazo: 30 s por orden, 5 s para IDENTIFY, 60 s para vaciar. La
  interrupción **no** se vincula a un puerto del núcleo: el servicio espera
  su disparo 2 ms y luego mira los registros, así que una interrupción
  perdida solo cuesta latencia. Sin interrupción duerme 100 µs entre miradas.
- **Errores.** Ante `PxIS` fatal (`TFES`, `HBFS`, `HBDS`, `IFS`, `OFS`), un
  plazo vencido o `PxTFD.ERR`, el servicio escribe en pantalla todo lo que
  sabe: el puerto, `IS` (el leído y el acumulado por la interrupción),
  `SERR`, `TFD` (estado y error), `CI`, `SACT`, `CMD`, `SSTS`, `SCTL` y el
  último FIS de dispositivo a host ([D-035](../decisiones/D-035.md)). Después
  detiene y recupera el puerto con COMRESET (`SCTL.DET` = 1 y luego 0, sin
  ahorro de energía) y repite la tanda fallida orden por orden y sin NCQ
  (una sola vez; repetir una lectura o una escritura completa del mismo
  rango es inocuo). Si falla otra vez el pedido da error. Si la
  recuperación no logra subir el enlace, el disco queda `CAIDO`, y el
  siguiente pedido intenta recuperarlo de nuevo. Los últimos errores quedan
  guardados por disco (`ERRORES`) y las cuentas de órdenes, errores y
  recuperaciones salen en `InfoDisco`.
- Lo que identifica y no usa: TRIM (se informa), la caché de lectura y los
  niveles de seguridad. No hay hot-plug: un disco que llega después no se ve
  hasta reiniciar el servicio.

### GPT (`gpt.rs`)
Lee el MBR protector y la cabecera de LBA 1, comprueba su firma, su CRC-32 y
el de la tabla de entradas, y la copia de respaldo del último LBA; si la
primaria no sirve usa la de respaldo (`estado_gpt::SOLO_RESPALDO`); si
ninguna sirve el estado es `INVALIDA` y no hay particiones; sin firma, `SIN_GPT`.
Las particiones son las entradas con tipo distinto de cero, comprobadas contra
el área usable. El servicio vuelve a leer la tabla en `PARTICIONES` y después
de toda escritura al disco entero.

**Tabla editable (`gpt::TablaGpt`, 2026-12-22).** La usa la instalación sobre
cualquier `AparatoBloques`: `leer` o `nueva(tamaño de bloque, bloques, azar)`,
`particiones`, `libres()` (primer sector y cantidad, alineados a 1 MiB),
`agregar(tipo, nombre, primero, cantidad, única)` (rechaza solapes, nombres
largos e identificadores repetidos), `quitar(índice)` y `escribir`. La copia de
respaldo va siempre al **último sector real**, con `último usable` y el MBR
protector acordes: una imagen copiada con `dd` a un aparato mayor trae su
respaldo a media memoria, se acepta la primaria y al escribir queda corregido
(la copia vieja queda como datos sin uso). Se conservan el GUID del disco, las
entradas que no cambian byte a byte, el código de arranque del MBR y un MBR
híbrido. `escribir` pone primero el respaldo, vacía, pone MBR, entradas y
cabecera primaria, vacía, y relee y compara todo. `guid_de_texto` es el
inverso de `guid_a_texto`. El servicio `disco` no la usa: no escribe tablas.

### Protocolo (`disco::{Peticion, Respuesta, …}`) y `disco::Cliente`
Por un canal, con `CanalLlamar`. Cada petición empieza con `Peticion`
(40 bytes: operación, disco, partición, opciones, lba, largo, desplazamiento);
cada respuesta con `Respuesta` (24 bytes: `estado` = 0 o `-(Error)`, `valor`,
`cantidad`). Ver la tabla en el comentario de `usuario/disco/src/lib.rs`.

| Operación | Qué hace |
|---|---|
| `LISTAR` | `InfoDisco` (168 bytes) de cada disco: puerto, capacidad, sectores lógico y físico, banderas, cuentas y textos |
| `IDENTIFICAR` | `InfoDisco` y los 512 bytes de IDENTIFY DEVICE |
| `PARTICIONES` | `InfoGpt` y las `InfoParticion` |
| `LEER` | hasta `MAX_BYTES_DATOS` (32 KiB) por mensaje |
| `ESCRIBIR` | ídem, con `FUA` opcional |
| `VACIAR` | FLUSH CACHE EXT |
| `ENERGIA` | informe de energía del servicio (`InformeEnergia`, 40 bytes) |
| `LEER_MEMORIA`, `ESCRIBIR_MEMORIA` | directo entre el disco y una `Memoria` del cliente, de cualquier largo |
| `CONECTAR` | otro canal como otra conexión, con o sin derecho de escritura |
| `ERRORES` | texto con los últimos errores del disco |

Direcciones: `lba` cuenta sectores lógicos del disco o, si `particion` no es
`SIN_PARTICION`, de la partición; el servicio comprueba que el pedido cabe y
da `FueraDeRango` si no. `largo` es múltiplo del sector; el desplazamiento de
las operaciones por memoria y su largo, múltiplo de página. En las
operaciones por memoria el servicio fija la `Memoria` del cliente en el
dominio DMA del controlador y el disco hace DMA sobre ella (sin copiar); si no
cabe en las tablas se parte en pedidos.

**Conexiones y derechos.** Cada conexión tiene derecho de escritura o es de
solo lectura (`SOLO_LECTURA`). Una conexión de solo lectura rechaza `ESCRIBIR`,
`ESCRIBIR_MEMORIA` y `VACIAR` con `SinDerechos` sin tocar el disco, y solo
deriva conexiones de solo lectura. El primer canal que se entrega al
lanzarlo tiene todos los derechos.

**Cliente.** `Cliente::nuevo(canal)`, `listar`, `identificar`, `particiones`,
`leer`, `escribir`, `vaciar`, `leer_memoria`, `escribir_memoria`, `errores`, `energia`,
`conectar(solo_lectura)` y `bloques(objetivo)`, que da un `Bloques` (con `AparatoBloques::identidad`: el disco y la partición, para que el servicio de archivos no monte dos veces lo mismo) que
implementa `comun::bloques::AparatoBloques` (así [fat](fat.md) se monta sobre
una partición real). `Objetivo::disco(n)` y `Objetivo::particion(n, p)`
eligen el disco o una partición.

**Escribir** (lo que usa el servicio [hibernar](hibernar.md) para la imagen
de hibernación): con un `Cliente` de
todos los derechos, `escribir(Objetivo::particion(disco, p), lba, datos,
fua)` o `escribir_memoria` para imágenes grandes, y después **`vaciar`**; la
escritura solo está en el medio permanente cuando `vaciar` vuelve (o si se usó
`FUA` en cada pedido). Las direcciones se comprueban contra la partición, así
que una partición ajena o el espacio fuera de ella no se alcanzan por
equivocación. Un error de escritura se devuelve y el detalle sale en
pantalla; la escritura que falló puede haber quedado a medias.

### Quién escribe
Hoy el único cliente que escribe es [hibernar](hibernar.md), por una conexión
con todos los derechos que `inicio` abre de la conexión del lanzamiento, y
solo en la partición GPT de hibernación de Nuvarok. Durante una hibernación
este servicio queda sin congelar (`hibernar` lo nombra en `NO_CONGELAR`) y
atiende las escrituras de la imagen mientras todo lo demás está congelado.

## Se toca libremente
- Los textos de los mensajes y de los registros de error.
- Los plazos de espera y `MAX_REGISTRO`.
- `MAX_BYTES_DATOS` (cabe en un mensaje de canal de 64 KiB).
- El nombre y el formato de `ERRORES`.

## No tocar sin revisar
- `servicio.rs#escribir_sectores` (con `por_memoria`): ver zona protegida;
  toda ruta nueva que escriba pasa por la comprobación de derechos y de rango.
- `servicio.rs#Acceso::detiene` y `avanzar`: el orden entre pedidos que se
  pisan.
- `ahci.rs#abrir`: el orden de puesta en marcha.
- `ahci.rs#correr`: la emisión, la espera y la recuperación.
- `ahci.rs#reanudar` y `ahci.rs#configuracion_perdida`: ver las zonas protegidas.
- `ahci.rs#disposicion-dma`: los desplazamientos del bloque DMA.
- Las disposiciones de `Peticion`, `Respuesta`, `InfoDisco`, `InfoGpt` e
  `InfoParticion` (tamaños comprobados al compilar): las comparten el servicio
  y sus clientes.

## Dónde tener más cuidado
- **Quien recibe un controlador de almacenamiento puede escribir en sus
  discos.** Por eso el [administrador](administrador.md) lo entrega, pero
  solo este servicio lo pide.
- **Un solo hilo habla con los discos.** Una orden lenta (un `vaciar` de 60 s, una recuperación)
  detiene a todos los clientes mientras dura.
- **Interrupciones.** No se vinculan a un puerto; si el modo de interrupción
  falla, el servicio funciona por sondeo, más lento.
- **Grupo de aislamiento.** El controlador 1022:43b8 comparte grupo con el
  USB y la red; el [administrador](administrador.md) da todo el grupo a un solo
  dueño. Por eso el servicio de disco corre, en esa máquina, dentro del
  [anfitrion](anfitrion.md) junto con `usb` y `red`: un proceso, un dueño. Un
  servicio de disco como programa propio con otro manejador del mismo grupo en
  otro proceso recibiría `Ocupado` para sus controladores de ese grupo
  ([E-045](../errores/E-045.md)).
- **No se probó en la máquina.** Esta declaración dice lo que hace el código;
  la prueba en la máquina real (ADATA SU630 de 447 GiB, controladores
  1022:43b8 y 1022:7901) está por hacerse y no existe aún resultado de ella.
- **Sin escritura probada.** Ninguna prueba escribe por este servicio: la ruta de
  escritura se revisó pero no se ejecutó contra un disco.
- **Después de dormir o de una hibernación.** Lo hecho para volver a tomar
  los controladores se escribió leyendo la especificación AHCI y el código
  del servicio, no se ha probado en la máquina: lo que el firmware deja de
  los controladores `1022:43b8` y `1022:7901` después de restaurar la imagen
  (si los deja reiniciados o en marcha con su propia memoria) es lo que la
  primera prueba debe mirar. Si el firmware dejó un puerto corriendo con sus
  propias listas, `reanudar` lo detiene (`ST` y `FRE` en 0) antes de
  programarle las suyas.
- **El servicio no sabe si el aparato se reinició** (`REANUDADO` llega también
  al cancelar una suspensión o una hibernación): por eso comprueba y solo
  entonces vuelve a tomarlo; la interrupción sí se pide otra vez siempre.
- **Una petición entre la conformidad y el sueño.** Después de dar la
  conformidad el servicio sigue atendiendo conexiones (si dejara de leerlas, su
  evento de nivel haría girar el ciclo). Una orden que llegue en ese
  intervalo puede quedar en vuelo cuando el sistema duerme; al despertar la
  detecta `configuracion_perdida` y se repite.
- **Si `inicio` no le da el recurso de energía**, el servicio funciona como
  antes y no se entera de nada: la sección de pruebas lo comprueba
  (`suscrito`).
- **Durante una hibernación** no debe pedir nada a otro proceso (por
  ejemplo al administrador) para escribir: los demás están congelados.

## Pruebas
La sección `gpt` de [inicio](inicio.md) prueba `TablaGpt` sobre discos en
memoria: una tabla nueva, y la de un disco de 128 MiB copiada a uno de 1 GiB
(agregar, releer sin la primaria, quitar; respaldo al final, MBR, GUID,
atributos y nombres).

Sección «discos AHCI» de `inicio` (declaración [inicio](inicio.md)): lanza el
servicio, comprueba que el administrador entregó los controladores, lista los
discos, muestra y verifica el IDENTIFY (modelo, serie, capacidad, sector, NCQ,
TRIM, velocidad, interrupción) contra su propia interpretación, muestra y
valida la GPT, lee sectores (extremos, repetidos, por mensajes, por memoria,
por partición y por disco entero), monta la partición EFI por `Bloques`,
comprueba que una conexión de solo lectura rechaza escribir y vaciar,
muestra las cuentas y los registros de error y comprueba que el servicio
está suscrito a los eventos de energía (`ENERGIA`, solo lee su informe). Con
memoria de un paginador propio comprueba que una fijación detenida no para al
servicio (responden la misma conexión y otra, y el paginador puede leer del
disco antes de dar las páginas) y que un cliente que se va con ella pendiente
no deja nada roto. El orden entre escrituras que se pisan no se prueba: la
sección no escribe. **Todo se hace por una conexión
de solo lectura: ninguna prueba escribe ni vacía el disco.** El servicio queda
corriendo; la sección de [hibernar](hibernar.md) le pide una conexión con
escritura para ese servicio (que en la prueba solo lee la GPT). Las funciones
puras (`ata::fis_registro`, `ata::interpretar`, `gpt::leer_tabla`, `crc32`)
están hechas sin dependencias para poder probarse aparte.
