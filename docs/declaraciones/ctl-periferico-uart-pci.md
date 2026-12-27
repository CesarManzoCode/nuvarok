---
id: ctl-periferico-uart-pci
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/uart-pci
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-periferico-uart-pci

## Qué hace y qué promete

Las UART 8250, 16450, 16550A, 16650, 16750, 16850 y 16950 de la placa (ACPI `PNP0500`,
`PNP0501`) y de tarjetas PCI y PCIe (genéricas de clase 07 00, Oxford, Exar, MosChip/NetMos
y WCH), con FIFO y RS-485. Las tarjetas con puerto paralelo en la misma función las lleva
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
- Tarjetas con reloj propio (SIIG, Timedia, Titan, Sunix, Brainboxes, Moxa, Advantech):
  solo por la regla genérica y a 115200 como base.
- Multiserie de clase 07 02; DesignWare (LPSS de Intel); UART del ACPI en memoria.

## Pruebas
Ninguna propia.
