---
id: ctl-periferico-uart-pci
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/uart-pci
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314, E-460]
zonas_protegidas: []
---

# ctl-periferico-uart-pci

## Qué hace y qué promete

Las UART 8250, 16450, 16550A, 16650, 16750, 16850 y 16950 de la placa (ACPI `PNP0500`,
`PNP0501`, en puertos de E/S o en memoria) y de tarjetas PCI y PCIe (genéricas de clase
07 00 y 07 02, Oxford, Exar, MosChip/NetMos, ASIX, WCH, Titan, SIIG, Timedia, Sunix,
Brainboxes, Advantech y Moxa, cada una con su reloj), con FIFO y RS-485. Las tarjetas con puerto paralelo en la misma función las lleva
[ctl-periferico-paralelo](ctl-periferico-paralelo.md).

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
La tabla de tarjetas.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- La regla genérica de clase tiene preferencia muy baja; usa 115200 como base.
- Abrir un puerto despierta al servicio para que arme el sondeo cuando no hay interrupción.

### Lo que falta
- Nada se compiló ni se probó.
- DesignWare (LPSS de Intel y las del ACPI de AMD): no es una tarjeta ni un puente; nadie
  publica todavía esas UART, que la familia `buses` necesitaría para Bluetooth por serie.
- Las Moxa quedan en el modo eléctrico con que arrancan (RS-232, 422 o 485) y sin su modo
  mejorado.
- Las UART del ACPI en memoria se suponen con un byte por registro.

## Pruebas
Ninguna propia.
