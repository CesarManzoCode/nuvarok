---
id: ctl-almacenamiento-ahci
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/ahci
depende_de: [comun, biblioteca, controlador, disco, ata, scsi, nvme-oculto]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-031, D-035, D-061]
errores: [E-048, E-150]
zonas_protegidas:
  - ruta: usuario/controladores/almacenamiento/ahci/src/ahci.rs#abrir
    huella: ""
    motivo: "Orden de puesta en marcha del controlador: traspaso BIOS/SO, reinicio, memoria DMA dada al controlador antes de arrancar cada puerto, bus maestro encendido solo con el dominio DMA creado, y GHC.IE al final. Un orden distinto hace que el controlador escriba por DMA en memoria que no se le dio."
  - ruta: usuario/controladores/almacenamiento/ahci/src/ahci.rs#correr
    huella: ""
    motivo: "Emisión de órdenes, espera con plazo, detección de errores y recuperación con COMRESET con todo el detalle de registros en pantalla (D-035). Un error mal tratado deja el puerto detenido o repite una escritura sin saberlo."
  - ruta: usuario/controladores/almacenamiento/ahci/src/ahci.rs#reanudar
    huella: ""
    motivo: "Vuelve a tomar un controlador que dormió o se restauró de una hibernación, sobre la memoria de DMA que ya tenía fijada. Conserva el orden de `abrir` (los puertos se detienen antes de reiniciar el controlador y no vuelven a arrancar hasta tener su lista de comandos y sus FIS recibidos) y comprueba con IDENTIFY que el disco del puerto es el mismo: si la comparación se afloja, un disco cambiado mientras no se miraba se usaría con la tabla de particiones y los datos del anterior."
  - ruta: usuario/controladores/almacenamiento/ahci/src/ahci.rs#configuracion_perdida
    huella: ""
    motivo: "Lo único que impide dar por terminada una orden en vuelo cuando el controlador se reinició (dormir, hibernar): un controlador reiniciado deja `CI` en 0, que se parece a «terminó». Compara `GHC.AE`, `CLB` y `FB` con lo programado en cada vuelta de `correr`. Quitar la comprobación devuelve datos de un búfer que el disco no llenó como si se hubieran leído."
  - ruta: usuario/controladores/almacenamiento/ahci/src/ahci.rs#disposicion-dma
    huella: ""
    motivo: "Disposición del bloque DMA de cada puerto (lista de órdenes, FIS recibido, 32 tablas de órdenes, búfer de 64 KiB): sus desplazamientos cumplen las alineaciones que exige AHCI (1 KiB, 256 B, 128 B) y el servicio los usa para armar las tablas."
---

# ctl-almacenamiento-ahci

Módulo de los controladores SATA con interfaz AHCI de cualquier fabricante, con sus
discos, unidades ATAPI y multiplicadores de puertos. Lo carga [disco](disco.md).
Investigación: [I-026](../investigacion/externa/I-026.md),
[I-070](../investigacion/externa/I-070.md).

## Qué hace y qué promete

### Partes
| Archivo | Qué tiene |
|---|---|
| `ahci.rs` | registros, puesta en marcha, órdenes, recuperación y reanudar (vino del servicio `disco`) |
| `ahci/atapi.rs` | órdenes PACKET y datos de sentido |
| `paquetes.rs` | el hilo de cada puerto con una lectora |
| `ahci/caliente.rs` | conectar y quitar en marcha; dejar quieto al soltar |
| `ahci/multiplicador.rs` | multiplicadores |
| `ahci/fbs.rs` | varios aparatos de un multiplicador a la vez |
| `ahci/sueltas.rs` | descarte, SMART, órdenes crudas, ALPM y DevSleep |
| `rarezas.rs` | qué controladores maneja y qué hacen mal ellos y sus discos |
| `unidades.rs` | el trait de la familia |

### Cuáles maneja
Todo lo de clase 01/06/01 y, con otra clase, los que se sabe que son AHCI: Intel, AMD
y NVIDIA en modo RAID, ATI SB600 a SB800, VIA, SiS, Promise, Marvell, ASMedia,
JMicron, ULi, HighPoint y los SSD Samsung de portátiles Apple.

### Puesta en marcha (`Controlador::abrir`)
1. Mapea el BAR y crea el dominio DMA; el bus maestro se enciende después.
2. `GHC.AE`, traspaso del firmware (`CAP2.BOH`, `BOHC`) y reinicio (`GHC.HR`); después,
   en Intel, enciende en PCS los puertos que el firmware apagó.
3. Interrupción: MSI-X, MSI, línea o, sin ninguna, sondeo.
4. COMRESET a todos los puertos antes de esperar a ninguno; con arranque escalonado
   (`CAP.SSS`), de a uno. Cada uno recibe su memoria, arranca y se identifica.
5. `GHC.IE` al final.

Cada puerto usa un bloque contiguo de 0x51000 bytes: lista de órdenes en 0, FIS
recibidos en 0x400, 32 tablas de 0x2000 desde 0x1000 y un búfer de 64 KiB en 0x41000.

### Órdenes
- READ/WRITE FPDMA (NCQ) en tandas de hasta 32, o DMA EXT, o DMA de 28 bits en discos
  viejos. Hasta 2048 sectores por orden, menos si el modelo lo pide.
- Las órdenes se hacen enteras dentro de `encolar`: los puertos de un controlador van
  de a uno. La interrupción se espera 2 ms y se miran los registros: una perdida solo
  cuesta tiempo.
- Las órdenes de paquete de una lectora puesta directo en un puerto van en un hilo de ese
  puerto (`paquetes.rs`): un disco dañado o una grabación no detiene a los demás. Los discos
  siguen por el camino de siempre (2026-12-27, sin compilar ni probar).
- Plazos: 30 s por orden, 5 s IDENTIFY, 60 s vaciar.
- ATAPI usa DMA solo en múltiplos de 16 bytes. Un `CHECK CONDITION` no reinicia el
  enlace: se arranca el puerto otra vez y se piden los datos de sentido.

### Varios aparatos de un multiplicador a la vez (FBS)
Escrito el 2026-12-28, sin compilar ni probar. Donde `CAP.FBS` y `PxCMD.FBSCP` lo dicen (o el
chip es un Marvell que sabe y no lo dice), las lecturas y escrituras de esos aparatos
esperan a `empujar`; si hay de dos o más y miden 256 KiB o más, van juntas, repartiendo las
ranuras. El puerto entra en FBS para esa tanda, con su propia área de FIS recibidos, y al terminar
vuelve a como estaba: un disco directo, los reinicios y las zonas protegidas no lo ven. Un
error sale de FBS, reinicia el multiplicador y repite los pedidos de a uno; al tercero, el puerto
deja de usarlo.

### NVMe escondidos por Intel RST
Solo si el fabricante es Intel, y con la AHCI ya abierta, llama a `rst::abrir` de
[nvme-oculto](nvme-oculto.md). Sus unidades salen junto a las SATA y sus órdenes,
esperas, suspensión y contadores van al `Grupo` (`Grupo::es_suya`). Con alguno,
`atiende_suspendido` es falso. Que fallen no quita los discos SATA.

### Errores
Ante un `PxIS` fatal, un plazo vencido o `TFD.ERR`, muestra todos los registros del
puerto y el último FIS ([D-035](../decisiones/D-035.md)), recupera con COMRESET y repite
la tanda de a una y sin NCQ, una vez. Si el enlace no sube, la unidad queda `CAIDA` y el
siguiente pedido vuelve a intentar. Una orden suelta que el disco rechaza no se repite
ni reinicia el enlace.

### Conexión en caliente
Mira los puertos cada segundo (100 ms si algo llega o se va). El mismo disco que vuelve
antes de 10 s sigue siendo la misma unidad; otro en su lugar es una nueva.

### Energía
- `suspender` manda FLUSH CACHE EXT a los discos escritos desde el último vaciado. No
  apaga nada: `atiende_suspendido` es verdadero.
- `reanudar` comprueba `GHC.AE`, `CLB`, `FB` y el arranque de cada puerto. Si algo se
  perdió, repite la puesta en marcha sobre la misma memoria y exige que IDENTIFY dé el
  mismo modelo, serie y capacidad. La interrupción se pide otra vez siempre.
- Una orden en vuelo cuando el controlador se reinició da error y se repite: `CI` en 0
  no se toma por «terminó» (`configuracion_perdida`).
- `ahorrar`: `Medio` permite el estado parcial; `Maximo`, slumber, DIPM y DevSleep;
  `DormirYa`, STANDBY IMMEDIATE. De entrada no cambia nada.

## Se toca libremente
Los textos, los plazos, y agregar controladores o modelos a `rarezas.rs` con su fuente
en I-070.

## No tocar sin revisar
Las cinco zonas protegidas, todas en `ahci.rs`: `abrir`, `correr`, `reanudar`,
`configuracion_perdida` y los desplazamientos `OFS_*` del bloque de DMA.

## Dónde tener más cuidado
- **Es el camino del disco de César** (ADATA SU630 en `1022:43b8` o `1022:7901`): ninguna
  rareza de la tabla le toca.
- Los aparatos de un multiplicador comparten puerto y memoria: reiniciar uno reinicia
  a todos.
- Lo que el firmware deja de los controladores al restaurar una hibernación no se ha
  visto en la máquina.

### Lo que falta
- Con FBS, un error reinicia el multiplicador entero en vez de limpiar solo el del aparato
  (`PxFBS.DEC`), y los vaciados, descartes y órdenes de paquete siguen yendo de a uno.
- **Órdenes de varios puertos a la vez**: el controlador atiende una tanda por vez.
- Una lectora detrás de un multiplicador comparte puerto con los demás: sus órdenes largas sí
  los detienen.
- Detrás de un multiplicador, un cambio hace reconocer el multiplicador entero, y
  `ahorrar` contesta `NoSoportado`.
- Un controlador de 32 bits con el búfer sobre 4 GiB: `NoSoportado`.
- Algunos Marvell y JMicron hacen DMA a nombre de otra función PCI: con la IOMMU, sus
  órdenes fallan.
- No se aplican: las rarezas atadas a una placa o portátil (suspensión, ahorro o enlace
  que no andan), el límite a 1,5 Gb/s de WD My Book y FreeAgent GoFlex, el error interno
  de `SERR` de SB600/700 y los discos ocultos por HPA.

## Pruebas
La sección «discos» de [inicio](inicio.md). Sin compilar ni probar en la máquina desde
que es un módulo (2026-12-25).
