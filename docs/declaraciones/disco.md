---
id: disco
tipo: declaracion
capa: pieza
codigo: usuario/disco
depende_de: [comun, biblioteca, administrador, controlador, catalogo, aparatos, programas, llamadas, scsi, optica, cinta]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-031, D-035, D-045, D-061]
errores: [E-045, E-046, E-048, E-150, E-417, E-469]
zonas_protegidas:
  - ruta: usuario/disco/src/servicio.rs#escribir_sectores
    huella: ""
    motivo: "La única función del servicio que arma un trabajo que cambia el disco o lo que tiene puesto (escribir, descartar, ceros, orden cruda, reiniciar). Comprueba antes que la conexión no sea de solo lectura y que el pedido cabe en el disco o en la partición. Aflojarla deja a un cliente sin derecho escribir en el disco, o fuera de su partición."
---

# disco

Servicio de discos en modo usuario (`usuario/disco`, crate `disco`, programa
`disco.elf`): carga el módulo de cada controlador de almacenamiento, lee la tabla
GPT de cada disco y atiende por canal
([D-021](../decisiones/D-021.md), [D-031](../decisiones/D-031.md)). No sabe de
ningún chip: eso es de los módulos de la familia `almacenamiento` de
[controlador](controlador.md), hoy [ahci](ctl-almacenamiento-ahci.md) y
[nvme](ctl-almacenamiento-nvme.md). Investigación:
[I-026](../investigacion/externa/I-026.md), [I-070](../investigacion/externa/I-070.md),
[I-129](../investigacion/externa/I-129.md).

## Qué hace y qué promete

### Arranque (`servicio.rs`)
`disco::servir(canal, administrador, catalogo, recursos) -> i64` es todo el servicio; la llama
`main.rs` o el [anfitrion](anfitrion.md) ([E-045](../errores/E-045.md),
[E-046](../errores/E-046.md)). De la lista del [administrador](administrador.md)
toma los aparatos cuyo mejor candidato en el [catálogo](catalogo.md) es de la familia
`almacenamiento`, y se suscribe a los que aparezcan después. Sin la conexión con el
catálogo no maneja ningún disco, y lo dice.
- La primera conexión se atiende cuando todos los controladores terminaron de
  arrancar o a los 25 s; lo que llega después aparece como disco nuevo.
- Un controlador que falla o deja de responder se vuelve a tomar cada 5 s, hasta 5
  veces seguidas, y otra vez cuando el administrador avisa que regresó.
- El número de un disco no cambia ni se reutiliza mientras viva el servicio.
- **Lo que no es PCI** (USB, SDIO, ACPI, virtio, VMBus) lo toma y lo sigue el gestor
  común de [controlador](controlador.md), al arrancar y en marcha. Los PCI siguen por el
  camino de siempre (2026-12-26).
- **IDE en modo compatible** (`concesion.rs`): si el módulo que le toca también está en
  el catálogo como `pci-puertos`, se le conceden los puertos fijos de los canales y las
  interrupciones ISA 14 y 15, y nada más, de los recursos `puertos-disco` e
  `interrupciones-disco`. A qué línea va cada una lo dice la MADT, que se lee al arrancar
  con `acpi-disco`; ese recurso se cierra enseguida. Sin los recursos, el módulo arranca
  con lo que dan sus BAR (2026-12-27).
- **Funciones SDIO** (`ofrecidos.rs`): las que ofrece un lector de tarjetas se publican en
  el administrador y cada cliente se atiende en un hilo propio, que habla con la tarjeta.
  Al dormir se espera 2 s a que estén quietas.

### Un hilo por controlador (`motor.rs`)
- Es el único que llama a su módulo. Parte cada trabajo según los `Limites` de la
  unidad, llena la cola del aparato y avisa al servicio al terminar. El hilo de las
  conexiones nunca espera a un disco: uno lento no detiene a los demás.
- Lo que está en curso guarda su memoria. Al terminar, el controlador se suelta
  primero y después la memoria que podía tocar.
- Sin `sabe::FUA`, una escritura con `FUA` se hace y después se vacía.
- Los datos por mensaje van por hasta 32 búferes propios de 64 KiB; sin
  `ControladorAlmacenamiento::dma`, por `Datos::Bytes`.
- Lee la GPT al aparecer un disco y cuando una escritura pudo cambiarla (`alcanza_la_tabla`).

### Fijar memoria de los clientes (`fijacion.rs`, [E-150](../errores/E-150.md))
Ni el hilo del servicio ni el del controlador fijan memoria ajena: esa llamada espera
a que las páginas estén, y pueden depender de este disco o no llegar nunca. Lo hacen
hasta 64 hilos, creados cuando hacen falta; uno detenido solo se gasta a sí mismo.
- **Orden.** Dentro de una conexión, un pedido espera a los anteriores sin terminar
  con los que se pisa; `VACIAR` espera a las escrituras anteriores de ese disco. Se
  guardan hasta 256 por conexión; el siguiente da `Ocupado`.
- **Cliente que se va.** Lo que no se mandó no se hace; lo que ya estaba en el
  controlador termina.

### Energía ([E-048](../errores/E-048.md))
- **`SUSPENDIENDO`** (dormir, o la instantánea de la hibernación): cada hilo termina lo
  que tiene, llama a `suspender` de su módulo y contesta; con todos se da la
  conformidad. El núcleo la espera 5 s: un vaciado más largo cancela la suspensión.
- **Escribir la hibernación.** Un trabajo que llega dormido se hace igual: directo si
  el módulo dice `atiende_suspendido`; si no, el hilo lo reanuda, lo hace y lo vuelve
  a suspender. No necesita a ningún otro proceso.
- **`REANUDADO`**: `reanudar` del módulo, que comprueba lo que conserva. Si falla, se
  suelta y se vuelve a tomar.
- `ENERGIA` devuelve `biblioteca::energia::InformeEnergia`.

### GPT (`gpt.rs`)
Lee el MBR protector y la cabecera de LBA 1, comprueba su firma, su CRC-32 y
el de la tabla de entradas, y la copia de respaldo del último LBA; si la
primaria no sirve usa la de respaldo (`estado_gpt::SOLO_RESPALDO`); si
ninguna sirve el estado es `INVALIDA` y no hay particiones; sin firma, `SIN_GPT`.
Las particiones son las entradas con tipo distinto de cero, comprobadas contra
el área usable. El servicio vuelve a leer la tabla en `PARTICIONES` y después
de una escritura al disco entero que salga del área usable, o si no hay una GPT
válida ([E-469](../errores/E-469.md); 2026-12-30, compila, sin probar en la máquina real).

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

### Protocolo (`lib.rs`) y `disco::Cliente`
Por un canal, con `CanalLlamar`: `Peticion` (40 bytes) y `Respuesta` (24 bytes). La
tabla de operaciones está en el comentario de `lib.rs`. Además de listar, leer,
escribir y vaciar: `DETALLE`, `SALUD`, `DESCARTAR`, `CEROS`, `CRUDA` (órdenes ATA,
SCSI o NVMe tal cual), `MEDIO`, `AHORRAR`, `REINICIAR`, `BUSCAR` y `SUSCRIBIR` (un
`EventoDisco` cuando un disco aparece, cambia o se va).
- `lba` cuenta sectores lógicos del disco o de la partición; lo que no cabe da
  `FueraDeRango`. Por mensaje van hasta `MAX_BYTES_DATOS` (32 KiB); por memoria, lo
  que sea, sin copiar, en múltiplos de página.
- **Derechos.** Una conexión `SOLO_LECTURA` recibe `SinDerechos` en todo lo que pasa
  por `escribir_sectores` y solo deriva otras de solo lectura.
- **Una sola unidad** (`Cliente::conectar_unidad`): conexión que no ve ni usa las demás,
  entera o solo para mirar y mover el medio. Deja de servir al cerrarse el canal que la
  acompaña. Es lo que [ancla](ancla.md) entrega.
- **Terminar lo empezado** (`a_medias.rs`, `opciones::TERMINAR`, 2026-12-28, sin compilar ni probar): la
  entera, retirada, solo sigue con la grabación, el borrado o la lectura que ya tenía empezada. Se
  sabe por las órdenes SCSI que pasan. Acaba al soltar el medio o tras 60 s sin escribir, sin leer y sin que la
  unidad se diga ocupada; borrar, dar formato, poner claves o mover elementos ya no se le
  aceptan. Quien siga escribiendo sin parar en el mismo disco puesto la conserva.
- **Ópticas, cintas y cambiadores** (`unidades.rs`): `Cliente::optica`, `cinta` y
  `cambiador` dan las piezas [optica](optica.md) y [cinta](cinta.md) sobre órdenes crudas.
  Hasta 32 KiB van en el mensaje; hasta 4 MiB (`MAX_BYTES_CRUDA`), por memoria. Una orden
  cruda que falla devuelve también los datos que llegaron
  ([E-417](../errores/E-417.md)).
- **Cortar** (`Cliente::conectar_cortable`, 2026-12-27, sin compilar ni probar): al cerrarse esa
  conexión se cancelan sus lecturas de medio extraíble en curso.
- `Cliente::bloques(objetivo)` da un `AparatoBloques` para montar encima un sistema de
  archivos.
- Una escritura está en el medio cuando vuelve `vaciar`, o si llevaba `FUA`. Una que
  falla puede haber quedado a medias.

### Quién escribe
[hibernar](hibernar.md), por una conexión con todos los derechos que abre `inicio`, en
la partición de hibernación de Nuvarok. Mientras tanto este servicio no se congela
([E-047](../errores/E-047.md)).

## Cómo se agrega un controlador de almacenamiento
1. Una carpeta `usuario/controladores/almacenamiento/<nombre>/` como dice
   [controlador](controlador.md), con `familia: Almacenamiento`. El servicio no se toca.
2. Implementar `Comun` y `ControladorAlmacenamiento`
   (`usuario/controlador/src/familias/almacenamiento.rs`, donde está el detalle):
   - Las unidades se anuncian por `novedades()`: `Nueva`, `Cambio` y `Retirada`, al
     iniciar o en marcha. Un número de unidad no se reutiliza.
   - `encolar` no espera: devuelve la orden si no hay lugar. Una mal hecha se acepta y
     termina con su fallo. Cada orden termina una sola vez, con sus `datos`.
   - `Limites` tiene que ser lo que el aparato cumple: el servicio parte según ellos.
   - `revisar` mira los plazos y las interrupciones perdidas; `espera_ms`, cada cuánto.
   - `suspender` deja lo escrito en el medio. `atiende_suspendido` solo es verdadero
     si después sigue atendiendo sin reanudar.
   - `Drop` detiene el aparato antes de soltar su memoria.
3. El firmware se pide con `leer_ya`: el paquete grande puede estar en este disco.
4. Los módulos de esta familia van solos en `ARRANQUE.PAQ`.
5. Lo común ya está hecho, en `usuario/controladores-comun/`:
   - [scsi](scsi.md): USB, UAS, RAID, UFS, ópticas y cintas implementan `Ejecutor` y
     usan `UnidadScsi`.
   - [ata](ata.md): IDE/PATA y todo lo que pase órdenes ATA.
   - [nvme](nvme.md): VMD y RST implementan `Enlace` y usan `Nvme`.
   Una biblioteca común nueva se agrega a mano a `members` del `Cargo.toml` raíz.

## Se toca libremente
Los textos, los plazos, el largo de los registros y `MAX_BYTES_DATOS` (cabe en un
mensaje de canal de 64 KiB).

## No tocar sin revisar
- `servicio.rs#escribir_sectores`: ver la zona protegida; toda operación nueva que
  cambie algo pasa por ahí.
- `servicio.rs#Acceso::detiene` y `avanzar`: el orden entre pedidos que se pisan.
- `motor.rs#acabar`: primero el controlador, después la memoria.
- La forma de `Peticion`, `Respuesta`, `InfoDisco`, `InfoGpt`, `InfoParticion` y
  `EventoDisco`: las comparten el servicio y sus clientes.

## Dónde tener más cuidado
- **Quien recibe un controlador de almacenamiento puede escribir en sus discos.** El
  administrador lo entrega, pero solo este servicio lo pide.
- **Grupo de aislamiento.** `1022:43b8` comparte grupo con el USB y la red: en la
  máquina de César el servicio corre en el [anfitrion](anfitrion.md).
- **Durante una hibernación** no se le puede pedir nada a otro proceso: están
  congelados.
- **Sin probar.** Ni compilado ni corrido desde que carga módulos (2026-12-25), y
  ninguna prueba escribe.

### Lo que falta
- Cancelar un pedido de un disco común: solo se cortan los de medio extraíble.
- De lo que ofrece un controlador (`Novedades::ofrecidos`) solo se publican las funciones
  SDIO; lo demás contesta «no está soportado».
- Una orden larga a una óptica o una cinta detiene a los otros discos del mismo
  controlador si su módulo no la hace aparte (AHCI e IDE sí, salvo tras un multiplicador).

## Pruebas
La sección `gpt` de [inicio](inicio.md) prueba `TablaGpt` sobre discos en memoria.

La sección «discos» lanza el servicio, comprueba que se tomaron todos los AHCI y NVMe,
compara lo listado con el IDENTIFY o el `DETALLE`, valida la GPT, lee (extremos, por
mensajes, por memoria, por partición), monta la partición EFI, comprueba que una
conexión de solo lectura rechaza escribir y vaciar, y muestra cuentas, errores y
energía. Con un paginador propio comprueba que una fijación detenida no para al
servicio y que un cliente que se va con ella pendiente no rompe nada. Todo va por una
conexión de solo lectura. No se prueban el orden entre escrituras, los eventos, la
salud ni las órdenes crudas.
