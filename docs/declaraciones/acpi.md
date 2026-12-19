---
id: acpi
tipo: declaracion
capa: base
codigo: nucleo/src/acpi/
depende_de: [nucleo, memoria, sinc, registro]
decisiones: [D-029, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/acpi/fadt.rs#direccion-generica
    huella: ""
    motivo: "Energía y reloj leen y escriben registros del hardware con ella; un cambio de ancho, de desplazamiento de bits o de espacio cambia lo que se escribe en el hardware."
  - ruta: nucleo/src/acpi/otras.rs#facs
    huella: ""
    motivo: "Escribe el vector de reactivación y el candado global que comparte con el firmware; un error aquí impide despertar de la suspensión."
---

# acpi

Tablas estáticas de ACPI: se leen, se validan y se exponen. Esta pieza no
ejecuta nada del firmware; el intérprete AML es otra pieza. Investigación de
base: [I-006](../investigacion/externa/I-006.md) (parte 6) e
[I-008](../investigacion/externa/I-008.md) (partes 8, 9 y 12).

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
- `ivrs()`, `srat()`, `slit()`: la tabla completa; la interpreta otra pieza.
- `facs() -> Option<FacsRef>`: vectores de reactivación de 32 y 64 bits
  (`fijar_vector_reactivacion_32/64`), firma de hardware, banderas, y el
  candado global (`adquirir_candado_global`, `liberar_candado_global`) con el
  protocolo de ACPI.
- `resumen()`: registra con `info!` cada tabla y lo principal de la FADT, la
  MADT, el HPET, la ECAM y el FACS.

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

## Dónde tener más cuidado
- Las tablas viejas son más cortas: toda lectura de un campo pasa por
  `leer_u8/16/32/64`, que devuelven 0 fuera del largo.
- Las tablas se usan con `&'static [u8]` porque nadie las escribe; el FACS es
  la excepción y se accede con lecturas y escrituras volátiles o atómicas.
- Una suma mala se acepta a propósito: muchas máquinas reales lo traen.
- El tamaño del índice es fijo; si hay más de 128 tablas se avisa y se ignoran
  las demás.

## Pruebas
- El programa `inicio` imprime el `resumen()` en la máquina real: deben salir
  la MADT con las CPU y el IOAPIC, la FADT, el HPET, la ECAM y el FACS.
- Una suma mala se ve como `aviso` en el registro y no impide el arranque.
