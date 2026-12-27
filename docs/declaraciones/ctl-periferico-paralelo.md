---
id: ctl-periferico-paralelo
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/paralelo
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-periferico-paralelo

## Qué hace y qué promete

El puerto paralelo de la placa (ACPI `PNP0400`, `PNP0401`) y los de tarjetas PCI y PCIe:
SPP, EPP, ECP y los modos de IEEE 1284 con su identificación. Las tarjetas que además traen
puertos serie en la misma función los ofrecen desde aquí. Se espera mirando: no usa la
interrupción del puerto.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
La tabla de tarjetas.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Toda espera del apretón de manos lleva plazo: un aparato apagado deja las líneas quietas.
- Los registros de una tarjeta que no está en la tabla se suponen por costumbre.

### Lo que falta
- Nada se compiló ni se probó.
- Interrupción y DMA del puerto.
- El ITE8872 y el paralelo del super-IO de VIA por PCI: sus registros no están en ningún BAR
  (el de VIA se toma por el ACPI, `PNP0400`).
- El segundo puerto serie del NetMos 9900 3012 (la fuente se contradice) y el de las SIIG de
  dos serie y un paralelo (la fuente ofrece uno).

## Pruebas
Ninguna propia.
