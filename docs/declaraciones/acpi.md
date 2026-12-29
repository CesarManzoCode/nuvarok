---
id: acpi
tipo: declaracion
capa: base
codigo: nucleo/src/acpi/
depende_de: [nucleo, memoria, sinc, registro, cpu, reloj]
decisiones: [D-011, D-021, D-029, D-035, D-045, D-061]
errores: [E-003, E-437]
zonas_protegidas:
  - ruta: nucleo/src/acpi/fadt.rs#direccion-generica
    huella: ""
    motivo: "Energía y reloj leen y escriben registros del hardware con ella; un cambio de ancho, de desplazamiento de bits o de espacio cambia lo que se escribe en el hardware."
  - ruta: nucleo/src/acpi/otras.rs#facs
    huella: ""
    motivo: "Escribe el vector de reactivación y el candado global que comparte con el firmware; un error aquí impide despertar de la suspensión."
  - ruta: nucleo/src/acpi/aml/interprete.rs#ceder
    huella: ""
    motivo: "Una evaluación que espera a un controlador de modo usuario suelta el intérprete y lo vuelve a tomar. Mientras está suelto corren otras evaluaciones: los métodos serializados, los mutex y el candado global que tiene la cedida siguen siendo suyos, y nada prestado de un `RefCell` puede cruzar la cesión. Romperlo mezcla dos ejecuciones del firmware o deja la máquina en abrazo mortal."
  - ruta: nucleo/src/acpi/embebido.rs#transacciones
    huella: ""
    motivo: "Toda transacción con el controlador embebido va con el intérprete tomado (y el candado global si `_GLK` lo pide). Dos a la vez mezclan sus bytes: el EC responde a una con el dato de la otra y puede escribir donde no era."
---

# acpi

Tablas estáticas de ACPI: se leen, se validan y se exponen; y el intérprete
AML (`acpi::aml`), que ejecuta el código del firmware (DSDT y SSDT).
Investigación de base: [I-006](../investigacion/externa/I-006.md) (parte 6),
[I-008](../investigacion/externa/I-008.md) (partes 8, 9 y 12) e
[I-013](../investigacion/externa/I-013.md) (estados de reposo, `_CST`, GPE) e
[I-063](../investigacion/externa/I-063.md) (aparatos, espacios, EC y reposo activo).

## Qué hace y qué promete

Se construye en Rust y sin dependencias ([D-029](../decisiones/D-029.md)); se
investigó cómo lo hacen los grandes antes de escribirlo y se tomaron
principios, no código ([D-045](../decisiones/D-045.md)). Todo problema de una
tabla se muestra completo en el registro y no se arregla a ciegas
([D-035](../decisiones/D-035.md)).

### Inicio: `acpi::iniciar(rsdp_fisica: u64) -> Result<(), Error>`
- Una sola vez, en la CPU de arranque, después de iniciar la memoria.
- Valida el RSDP: firma `"RSD PTR "`, suma de verificación de 20 bytes y
  revisión. Con revisión 2 o más valida además la suma de la estructura
  extendida; si falla, avisa y usa la RSDT. Una firma o una suma de 20 bytes
  malas es `FormatoInvalido`.
- Toma la XSDT; si falta o no sirve, la RSDT.
- Cada tabla se valida (firma de letras mayúsculas, dígitos o `_`, largo entre
  36 bytes y 64 MiB, suma de verificación). **Una suma mala se registra con
  `aviso!` y la tabla se usa igual** si su largo es coherente; una firma o un
  largo imposibles la descartan con aviso.
- Cada tabla se mapea con el mapa directo si `esta_en_mapa_directo`, y si no
  con `mapear_mmio(..., Cache::Normal)`. Los mapeos nunca se deshacen.
- Con la FADT localiza la DSDT (`X_DSDT` si no es 0; si no `DSDT`) y la agrega
  al índice, y localiza el FACS (`X_FIRMWARE_CTRL` si no es 0; si no
  `FIRMWARE_CTRL`).
- El índice es fijo (hasta 128 tablas más la DSDT) y no usa memoria dinámica.

### Consultas (`acpi::tablas`, reexportadas en `acpi`)
- `tabla(firma: [u8; 4], indice: usize) -> Option<&'static [u8]>`: la tabla
  completa, con su cabecera.
- `tablas() -> impl Iterator<Item = ([u8; 4], u64, usize)>`: firma, dirección
  física y largo de cada tabla, incluida la DSDT.
- `dsdt() -> Option<&'static [u8]>` y `dsdt_fisica() -> Option<u64>`.

### MADT (`acpi::madt`)
`cpus()` (entradas tipo 0 y 9), `ioapics()`, `sobrescrituras()` (tipo 2),
`nmis_locales()` (tipos 4 y 0xA; `uid_procesador == TODAS_LAS_CPU` es "todas"),
`direccion_apic_local()` (con la sobrescritura tipo 5; sin MADT, 0xFEE00000),
`tiene_pic_8259()` (sin MADT se supone que sí, para que se apague).
`acpi::Polaridad { Defecto, Alta, Baja }` y `acpi::Disparo { Defecto, Flanco, Nivel }`
los usa `cpu::ioapic`.

### FADT (`acpi::fadt`)
`fadt() -> Option<&'static Fadt>` con SCI_INT, SMI_CMD, ACPI_ENABLE/DISABLE,
PM1a/b EVT y CNT, PM2_CNT, PM_TMR, GPE0/1 con sus largos, banderas
(`BANDERA_*`: RESET_REG_SUP, HW_REDUCED_ACPI, S4_RTC_STS_VALID, TMR_VAL_EXT…),
RESET_REG y RESET_VALUE, SLEEP_CONTROL/STATUS, IAPC_BOOT_ARCH (`ARQ_*`: 8042,
sin VGA, MSI no soportado, sin CMOS RTC), registros de alarma del día y del mes
y siglo del RTC. Las tablas viejas son más cortas: lo que no cabe queda en 0 o
`None`. De cada bloque se prefiere la dirección `X_` (GAS de 64 bits) y, si no
existe, la de 32 bits como puertos de E/S; si difieren, avisa.

`DireccionGenerica` (GAS): `leer(&self) -> Result<u64, Error>` y
`escribir(&self, valor: u64) -> Result<(), Error>` en espacio de memoria (se
mapea sin caché la primera vez y se conserva) y de puertos de E/S; respeta
ancho, desplazamiento de bits y tamaño de acceso (leer-modificar-escribir si el
campo no ocupa todo el acceso). `con_desplazamiento(bytes, ancho_bits)` llega
al registro de habilitación de un par estado/habilitación. Los demás espacios
dan `NoSoportado`.

### Otras tablas (`acpi::otras`)
- `hpet() -> Option<HpetAcpi>`: dirección, espacio, comparadores, contador de
  64 bits, fabricante, número y tic mínimo.
- `regiones_ecam()` (MCFG) → `RegionEcam { base, segmento, bus_inicio, bus_fin }`.
- `ivrs()`, `dmar()`, `srat()`, `slit()`, `hest()`: la tabla completa; la interpreta
  otra pieza (`hest` la lee `aparatos` para saber qué errores de PCIe
  atiende primero el firmware).
- `facs() -> Option<FacsRef>`: vectores de reactivación de 32 y 64 bits
  (`fijar_vector_reactivacion_32/64`), firma de hardware, banderas, y el
  candado global (`adquirir_candado_global`, `liberar_candado_global`) con el
  protocolo de ACPI.
- `resumen()`: registra con `info!` cada tabla y lo principal de la FADT, la
  MADT, el HPET, la ECAM y el FACS.

### Intérprete AML (`acpi::aml`)
Escrito desde la especificación ACPI 6.x (capítulos 5, 19 y 20), sin código de
nadie: ni ACPICA, ni el crate `aml`, ni Linux ([D-011](../decisiones/D-011.md)).

**Forma.** El AML se interpreta directo sobre los bytes de la tabla: cada
término se decodifica y se ejecuta en el mismo paso; los cuerpos de `If`,
`While` y de los métodos se saltan con su largo de paquete, y los nombres se
buscan al ejecutar (así se resuelven las referencias hacia adelante). Un solo
hilo ejecuta AML en cada momento (ver «Cesión»): todo el estado vive detrás de un `Cerrojo` y por eso
usa `Rc`/`RefCell` por dentro; hacia afuera solo sale un `Valor` copiado. El
intérprete corre en una pila propia de 256 KiB (las de los hilos del núcleo
son de 16 KiB) y comprueba en cada nivel de anidamiento que queden 32 KiB.

**Inicio: `aml::iniciar() -> Result<(), ErrorAml>`.** Una vez, después de
`acpi::iniciar`, de la memoria, del reloj y de los hilos; nunca desde una
interrupción. Carga la DSDT y todas las SSDT y PSDT (la revisión de la DSDT
menor que 2 pone los enteros en 32 bits); ejecuta `_REG(espacio, 1)` de
SystemMemory, SystemIO y PCI_Config en cada aparato con regiones de ese
espacio; después `\_INI`, `\_SB._INI` y, del padre a los hijos en el orden de
definición, el `_INI` de cada aparato presente según `_STA` (sin `_STA` vale
0x0F; ausente pero funcional: se recorren sus hijos sin `_INI`; ni presente ni
funcional: no se entra). Un error en una tabla, un `_STA` o un `_INI` se
registra y no detiene el resto; dentro de una tabla, el error de un bloque
(`Scope`, `Device`…) se registra y la carga sigue después del bloque. Falla
solo si no hay DSDT o no hay memoria para la pila.

**Cesión.** `Sleep` de 1 ms o más, `Wait`, un mutex ocupado y el acceso a un
espacio que atiende un controlador de modo usuario sueltan el intérprete
mientras esperan, con hasta 8 evaluaciones cedidas a la vez (cada una con su
pila). Lo que la cedida tiene (métodos serializados, mutex, candado global)
sigue siendo suyo: otra evaluación que lo necesite espera hasta 5 s y después
falla con error claro. Cada evaluación lleva un plazo que se mira en `While`,
en las esperas y al volver de cada cesión.

**Evaluar en un aparato** (`evaluar_en`, `evaluar_valor_en`, `existe_en`, `argumentos_en`): el
nombre es relativo al aparato, no se busca hacia arriba, con plazo.
`aparatos()`, `aparatos_con_id`, `ruta_aparato`, `resolver_desde`, `dsm`,
`funciones_dsm`, `lpi`, `recurso_energia` y `usuarios_de_recurso` son lo que
usan `aparatos::acpi` y `energia`.

**Espacios atendidos desde modo usuario** (`agregar_servidor`,
`conectar_servidor`, `quitar_servidor`, trait `ServidorEspacio`): SMBus, IPMI,
GeneralPurposeIO, GenericSerialBus y los de fabricante (0x80 a 0xFF). Una
región es de un servidor si su conexión nombra el aparato de él; sin conexión,
si cuelga de él. Agregar no evalúa nada; `conectar` corre `_REG(espacio, 1)` y
`quitar`, `_REG(espacio, 0)`.

**Interfaz.**
- `evaluar(ruta: &str, argumentos: &[Valor]) -> Result<Valor, ErrorAml>`: ruta
  absoluta (`\` opcional; cada segmento de 1 a 4 letras se completa con `_`).
  Un método se ejecuta; un dato se devuelve; un campo se lee; otro objeto
  vuelve como `Valor::Referencia` con su ruta. Si no existe es `NoEncontrado`
  sin registrar nada; cualquier otro error se registra completo.
- `evaluar_serializado(ruta: &str, argumentos: &[u8]) -> Result<Vec<u8>, ErrorAml>`:
  lo mismo con argumentos y resultado serializados (para `AcpiEvaluar`).
- `existe(ruta: &str) -> bool`; `recorrer(f: impl FnMut(&str, TipoObjeto))`:
  todo el espacio de nombres en orden (padre antes que hijos), con el
  intérprete ya soltado (`f` puede evaluar).
- `notificaciones() -> Vec<Notificacion { ruta, valor }>`: saca los `Notify`
  del firmware (cola de 256; al llenarse se descarta el más viejo con aviso).
- `instalar_manejador(espacio: u8, Box<dyn ManejadorRegion>)`: atiende un
  espacio que el núcleo atiende por su cuenta (EmbeddedControl, CMOS, PCC) y
  ejecuta los `_REG` de ese espacio. `ManejadorRegion` tiene `leer`,
  `escribir` (accesos de 8 a 64 bits con `AccesoRegion { espacio, direccion,
  ancho_bits, atributo, largo_acceso, conexion, dueno }`) y `transferir` (los
  espacios de búfer: SMBus, IPMI, GenericSerialBus, PCC, PRM).
- `aml::recursos::decodificar(&[u8]) -> Result<Vec<Recurso>, ErrorAml>`:
  plantillas de recursos (`_CRS`, `_PRS`): IRQ, DMA, I/O, Fixed I/O, Fixed
  DMA, Memory24, Memory32, Memory32Fixed, Word/DWord/QWord/Extended Address
  Space, Extended Interrupt, Generic Register; lo demás como `Otro`.
- Ayudas para el núcleo (cada una registra sus errores):
  - `estado_reposo(n: u8) -> Option<(u8, u8)>`: `(SLP_TYPa, SLP_TYPb)` de
    `\_Sn_` (también la forma vieja de un solo entero).
  - `preparar_reposo(n)` (`\_PTS`), `al_despertar(n)` (`\_WAK`, avisa si su
    estado no es 0), `modo_interrupciones_apic()` (`\_PIC(1)`, antes de leer
    `_PRT`): `Result<(), ErrorAml>`; si el objeto no existe, no hacen nada.
  - `rutas_pci(segmento: u16, bus: u8) -> Vec<RutaPci { dispositivo, pin, gsi }>`:
    el `_PRT` del aparato de ese bus (el puente raíz PNP0A03/PNP0A08 con ese
    `_SEG` y `_BBN` —o el inicio del rango de buses de su `_CRS`—, o el puente
    PCI cuyo bus secundario es ese). Una entrada con aparato de enlace toma la
    interrupción del `_CRS` del enlace; si es un descriptor IRQ, `gsi` es la
    IRQ ISA tal cual, sin las sobrescrituras de la MADT.
  - `estados_c(cpu_uid: u32) -> Vec<EstadoC { registro, tipo, latencia_us, potencia_mw }>`
    y `cppc(cpu_uid: u32) -> Option<Cpc>` (entradas 2 a 22 de `_CPC`, cada una
    `EntradaCpc::{Entero, Registro, Ausente}`). El procesador es el `Device`
    ACPI0007 con ese `_UID` o el `Processor` con ese ProcessorID o `_UID`.

**`Valor` y su formato serializado** (`comun::llamadas::valor_acpi`): little
endian, sin relleno. Tipo `u32` y después: `NINGUNO` nada; `ENTERO` `u64`;
`CADENA` y `BUFER` largo `u32` y los bytes (la cadena sin cero final);
`PAQUETE` cantidad `u32` y cada elemento; `REFERENCIA` largo `u32` y la ruta
absoluta. Los argumentos de `AcpiEvaluar` son una cantidad `u32` (0 a 7) y
cada argumento; como la llamada no lleva su largo, el formato se delimita
solo. Al leer: anidamiento hasta 16, largos acotados por lo que queda y
cadenas en UTF-8 válido.

**Lenguaje.** Todo el AML de ACPI 6.x: espacio de nombres (`Scope`, `Device`,
`Processor`, `PowerResource`, `ThermalZone`, `Method`, `Name`, `Alias`;
`External` se ignora), datos, `OperationRegion` de todo espacio, `Field`,
`IndexField`, `BankField` (AccessType, LockRule con el candado global,
UpdateRule, `AccessAs`, `Connection`), `CreateXField`, `Mutex`, `Event`,
Arg0–6 y Local0–7, todas las expresiones y el control de flujo, conversiones
implícitas de `Store` y de los operandos (ACPI 19.3.5), `Load`, `LoadTable`,
`Unload`, `DataTableRegion`, `Notify` (a la cola y al registro), `Fatal`
(error registrado), `Stall` con `reloj::esperar_ns` y `Sleep` cediendo. Búsqueda de
nombres: hacia arriba para un segmento solo, `\`, `^`, nombres dobles y
múltiples. `\_OS` = "Microsoft Windows NT", `\_REV` = 2, `\_GL`, y `\_OSI`
responde que sí a Windows 2000 a Windows 2022 y a "Module Device",
"Processor Device", "3.0 Thermal Model" y "Extended Address Space Descriptor"
(cada cadena preguntada se registra una vez). Un `Name` repetido avisa y queda
el primero; un `Device` repetido reúsa el nodo.

**Regiones.** SystemMemory por el mapa directo si lo cubre, si no con
`mapear_mmio(página, 4096, Cache::SinCache)` (cada página se mapea una vez y
se conserva); accesos volátiles del ancho del campo, alineados (sin alinear,
de a un byte). SystemIO con `in`/`out` (QWord en dos accesos de 32 bits).
PCI_Config por la ECAM de la MCFG, o por 0xCF8/0xCFC en el segmento 0 y los
primeros 256 bytes; la dirección sale del `_SEG` y `_BBN` del puente raíz y
del `_ADR` de cada aparato hacia abajo, siguiendo el bus secundario de cada
puente PCI intermedio, y se calcula una vez por región. Un acceso se acepta si
no pasa del largo de la región redondeado al ancho del acceso. Un espacio sin
manejador es un error `SinManejador` que se registra.

**Puentes raíz y `_OSC` de PCI** (`aml::puentes_raiz`, `aml::osc_pcie`):
`puentes_raiz() -> Vec<PuenteRaiz { ruta, segmento, bus }>` lista los
aparatos PNP0A03/PNP0A08 con su `_SEG` y su primer bus. `osc_pcie(ruta,
soporte, control) -> Result<ControlOsc, ErrorAml>` llama el `_OSC` del
puente con el UUID de PCI (revisión 1, 3 palabras): primero la consulta
(bit 0) y solo si concede todo lo pedido, el pedido real. `ControlOsc::SinOsc`
si no hay `_OSC`, `Rechazado(primera palabra)` si devuelve error (bits 1 a
3), `Concedido(control)` con lo concedido. Lo usa `aparatos` para AER.

**Límites** (constantes públicas de `aml`): 64 llamadas anidadas;
`While` de hasta 0xFFFF_FFFF vueltas y 30 s; búferes y cadenas de 4 MiB;
paquetes de 65 536 elementos; 64 niveles de anidamiento de paquetes y
referencias; `Sleep`/`Stall` de 2 s como mucho; 30 s de espera por el candado
global cuando el AML pide esperar para siempre.

**Errores.** `ErrorAml { clase: ClaseErrorAml, detalle, ubicacion: Option<Ubicacion { tabla, desplazamiento, metodo }> }`;
se convierte en `comun::llamadas::Error`. Nunca hay pánico por culpa del
firmware.

### Procesador y calor (`aml::procesador`)
`estados_lpi`, `rendimiento` (`_PCT`, `_PSS`, `_PPC`), `dominio_de_rendimiento` (`_PSD`), `estrangulamiento` (`_PTC`, `_TSS`, `_TPC`),
`declarar_capacidades` (`_PDC`), `zonas_termicas` y `temperatura_de_zona`. Lo que el firmware da mal se registra y se omite. Los
usa [energia](energia.md). Escrito el 2026-12-25, sin compilar ni probar.
### Espacios del núcleo (`acpi::espacios`)
`iniciar()`, desde `energia::iniciar`. SystemCMOS: índices 0x0E en adelante
(la hora y la alarma son de `reloj::rtc`: `SinDerechos`). PCC: subespacios
tipos 0 a 3 de la PCCT, con su doorbell, el bit de orden completa, la latencia
nominal y el tiempo mínimo entre órdenes.

### Controlador embebido (`acpi::embebido`)
- Con ECDT funciona antes de los `_INI`; sin ella, desde `iniciar()`, con el
  `_CRS` del aparato PNP0C09 (datos y después órdenes).
- Lectura, escritura, ráfaga para accesos de varios bytes, tres intentos y
  500 ms por paso.
- Eventos: el GPE de `_GPE` despierta al hilo «embebido», que pregunta el
  código y evalúa `_Qxx`. Sin GPE utilizable, o con 2 000 activaciones vacías
  en un segundo, queda apagado y se pregunta cada 250 ms.
- `suspender()` después de `_PTS` y `reanudar()` después de `_WAK`: no se
  empieza ningún evento en medio. En el reposo activo sigue funcionando.
- Sus puertos son del núcleo (`usa_puerto`) y su aparato no se entrega.
- Desde fuera se lee y se escribe solo con `operar` (la llamada `AcpiEc`): toma el intérprete
  como cualquier transacción y contesta `Ocupado` suspendido.

### Lo que falta
- `AcpiPuertosConEc` hace hasta 256 accesos a puertos con un mutex del controlador embebido libre; no toma el mutex, solo impide que el AML entre mientras dura la llamada.
- `OperationRegion` FFixedHW: sin definición pública para x86; `SinManejador`.
- PRM (plataforma por UEFI) y PCC tipos 4 y 5: `SinManejador` o error de
  subespacio que nombra el tipo.
- SMBus por el controlador embebido (ACPI0001): lo tiene que atender un
  controlador de modo usuario; el núcleo no trae uno.
- EC de hardware reducido que interrumpe por GpioInt: se le pregunta cada 250 ms.
- Ejecutado en máquina: nada de lo de esta parte se ha probado.

## Se toca libremente
Los cuerpos de las funciones, mientras se cumplan los contratos de esta hoja y
los de [nucleo](nucleo.md). Agregar campos de la FADT o entradas de la MADT.

## No tocar sin revisar
- `fadt.rs#direccion-generica`: energía y reloj escriben el hardware con ella.
  El ancho de acceso sale de `ancho_bits` y, si es 0, de `acceso`; un cambio
  ahí cambia qué instrucción de entrada/salida se emite.
- `otras.rs#facs`: el protocolo del candado global (pendiente y poseído) es el
  de ACPI; al soltar, si el firmware esperaba, quien llama debe activar
  GBL_RLS en PM1. Aquí no se hace porque PM1 es de energía.
- `aml/pila.rs`: cambia la pila con ensamblador (guarda `rsp` en `r12`, salta
  a la pila del intérprete, llama y vuelve). Un cambio ahí corrompe la pila
  del hilo que llama.
- `aml/regiones.rs`: es la única parte del intérprete que toca el hardware
  (memoria física, puertos, configuración PCI).
- `aml/interprete.rs`: la afirmación `unsafe impl Send for Interprete` vale
  solo porque ningún `Rc` sale del intérprete y todo uso pasa por el cerrojo.

## Dónde tener más cuidado
- Dirección ECAM ([E-003](../errores/E-003.md)): `base + (bus << 20) + …` con el número de bus absoluto; la base de la MCFG es la del bus 0 del segmento.
- Las tablas viejas son más cortas: toda lectura de un campo pasa por
  `leer_u8/16/32/64`, que devuelven 0 fuera del largo.
- Las tablas se usan con `&'static [u8]` porque nadie las escribe; el FACS es
  la excepción y se accede con lecturas y escrituras volátiles o atómicas.
- Una suma mala se acepta a propósito: muchas máquinas reales lo traen.
- El tamaño del índice es fijo; si hay más de 128 tablas se avisa y se ignoran
  las demás.
- AML: orden de candados: el cerrojo del intérprete, después `NOTIFICACIONES`,
  después el registro. Ninguna función de `aml` se llama con un candado
  giratorio tomado ni desde una interrupción (las GPE se atienden en un hilo).
- AML: el candado global del firmware se toma con el protocolo del FACS; al
  soltarlo, si el firmware esperaba, el intérprete activa GBL_RLS (bit 2) en
  PM1a/PM1b_CNT con leer-modificar-escribir que deja SLP_EN (bit 13) en 0.
- AML: `conectar_servidor` y `quitar_servidor` nunca van en el hilo del
  controlador: su `_REG` puede usar ya el bus que él mismo atiende.
- AML: los mutex los tiene la evaluación en curso; si al terminar quedan
  tomados (o el candado global), se sueltan con aviso. Los niveles de
  sincronización no se hacen cumplir.
- AML: los objetos que crea un método se borran al salir; los nodos llevan
  generación, así que un `IdNodo` viejo nunca apunta a otro objeto.
- AML: ningún `Rc` ni `RefCell` sale del intérprete; todo préstamo pasa por
  `prestar`/`prestar_mut`, que devuelven error en vez de pánico.
- AML: lo que cuelga de `Load` se carga desde la raíz; `Unload` quita los
  nodos de esa tabla.

## Pruebas
- El programa `inicio` imprime el `resumen()` en la máquina real: deben salir
  la MADT con las CPU y el IOAPIC, la FADT, el HPET, la ECAM y el FACS.
- Una suma mala se ve como `aviso` en el registro y no impide el arranque.
- AML en la máquina real: `aml::iniciar()` debe registrar la carga de la DSDT
  y de cada SSDT con su cantidad de objetos, y el resumen de `_INI`.
  `estado_reposo(5)` debe dar `(5, 0)` y `estado_reposo(3)` `(3, 0)`
  ([I-013](../investigacion/externa/I-013.md)); `estados_c` de cada hilo, C1
  FFixedHW con latencia 1, C2 en el puerto 0x414 con 18 y C3 en 0x415 con 350.
- `recorrer` debe listar `\_SB_.PCI0` (o el nombre del puente raíz) y
  `rutas_pci(0, 0)` las rutas del bus 0 después de `modo_interrupciones_apic()`.
