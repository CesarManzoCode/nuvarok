---
id: ioapic
tipo: declaracion
capa: base
codigo: nucleo/src/cpu/ioapic.rs
depende_de: [nucleo, acpi, memoria, sinc]
decisiones: [D-029, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/cpu/ioapic.rs#entrada-de-redireccion
    huella: ""
    motivo: "La posición de los bits de la entrada de redirección (vector, polaridad, disparo, máscara, destino) es la del hardware; un bit mal puesto apaga o desvía una interrupción de un aparato."
---

# ioapic

Enrutado de las interrupciones externas (GSI) hacia un APIC local, y apagado
del PIC 8259 heredado. Investigación de base:
[I-008](../investigacion/externa/I-008.md), parte 9.

## Qué hace y qué promete

Se construye según [D-029](../decisiones/D-029.md) y siguiendo los principios de
los grandes ([D-045](../decisiones/D-045.md)); cualquier fallo se muestra
completo ([D-035](../decisiones/D-035.md)).

- `iniciar() -> Result<(), Error>`: una vez, en la CPU de arranque, después de
  `acpi::iniciar`. Si la MADT dice que hay PIC 8259 lo remapea a los vectores
  0x20..0x2F y enmascara todas sus líneas. Mapea cada IOAPIC de la MADT con
  `mapear_mmio(.., Cache::SinCache)`, lee versión y número de entradas, y
  **deja todas las líneas enmascaradas**. Un IOAPIC que no responde o con
  dirección 0 se avisa y se omite. Sin ningún IOAPIC devuelve `NoEncontrado`:
  el arranque sigue con un error visible, y quedan sin interrupción los aparatos
  que no usan MSI.
- `enrutar(gsi, vector, apic_destino, disparo, polaridad) -> Result<(), Error>`:
  entrega fija, destino físico. **La línea queda enmascarada**; se abre con
  `desenmascarar`. `Defecto` significa ISA (flanco, activo alto) para los GSI 0
  a 15 y PCI (nivel, activo bajo) para los demás. Vector menor que 0x10:
  `ArgumentoInvalido`. Destino de 0xFF o más sin remapeo de interrupciones (no
  cabe en el IOAPIC): `FueraDeRango`. GSI que ningún IOAPIC atiende:
  `NoEncontrado`.
- `enmascarar(gsi)`, `desenmascarar(gsi)`.
- `eoi_nivel(gsi, vector)`: versión 0x20 o posterior, escribe el EOI directo;
  anteriores, limpian el IRR remoto pasando la línea a flanco, enmascarada, y
  restaurándola.
- `gsi_de_irq_isa(irq: u8) -> (u32, Disparo, Polaridad)`: aplica las
  sobrescrituras de la MADT (bus 0). Sin sobrescritura: el mismo número, flanco
  y activo alto. Nunca devuelve `Defecto`.
- `cantidad() -> usize`: IOAPIC iniciados. `entradas_de(id) -> u32`: líneas de uno.
- `fijar_remapeo(remapeo)`: la usa la IOMMU de Intel. Desde ahí `enrutar` pide a
  `remapeo` la entrada de la línea y la escribe en formato remapeado (índice en
  63:49 y 11, bit 48 en 1). Con una línea ya enrutada: `EstadoIncorrecto`. Con
  AMD no se llama: su remapeo usa el formato de siempre.

El par índice/dato de cada IOAPIC se protege con un candado único; el orden con
otros candados: este es siempre el último que se toma.

## Se toca libremente
Los cuerpos, mientras se cumplan estos contratos y los de [nucleo](nucleo.md).

## No tocar sin revisar
- `ioapic.rs#entrada-de-redireccion`: bits 7:0 vector, 10:8 modo de entrega,
  11 modo de destino, 12 estado de entrega, 13 polaridad (1 = activo bajo),
  14 IRR remoto, 15 disparo (1 = nivel), 16 máscara, 63:56 destino. Se escribe
  siempre primero la parte alta y después la baja, para que la línea nunca
  quede abierta con un destino a medias.

## Dónde tener más cuidado
- El SCI de ACPI (`SCI_INT` de la FADT) es un GSI y suele tener sobrescritura
  a nivel y activo bajo; quien lo enruta debe usar la sobrescritura de la MADT
  y no suponer ISA.
- Con APIC ID de 255 o más hace falta el remapeo de Intel (`fijar_remapeo`).

## Pruebas
- En la máquina real, tras `iniciar`, el registro muestra cada IOAPIC con su
  versión y su rango de GSI; `inicio` enruta una línea y comprueba que llega.
