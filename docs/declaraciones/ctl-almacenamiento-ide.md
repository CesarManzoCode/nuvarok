---
id: ctl-almacenamiento-ide
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/ide
depende_de: [biblioteca, controlador, buses, ata, disco-ata, disco]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-ide

Módulo de los controladores IDE (PATA, y SATA de Intel en modo IDE). Investigación: I-103.

## Qué hace y qué promete
Toma la clase PCI 01/01 y, por el bus `pci-puertos`, el aparato con los puertos
fijos del modo compatible. Programa los modos PIO, DMA y UDMA de Intel (PIIX,
ICH y sus SATA), AMD, nForce, VIA, SiS, ALi y ATI IXP; en los demás respeta lo
que dejó el firmware. Lo de los discos lo hace [disco-ata](disco-ata.md).

## Se toca libremente
Las tablas de tiempos de un chip, cotejándolas con su fuente.

## No tocar sin revisar
Los registros de configuración de cada chip: un tiempo mal puesto corrompe datos.

## Dónde tener más cuidado
Con un cable de 40 hilos no se pasa de UDMA2; la detección de cable depende del chip.

### Lo que falta
- El servicio `disco` solo entrega aparatos PCI: sin la concesión `pci-puertos`
  los canales en modo compatible no se usan y el diario lo dice. VIA y SiS 5513
  necesitan además la concesión para ver su puente sur (`hay_pci`); sin ella se
  dejan los tiempos del firmware.
- SiS: no se hace la detección del puente sur escondido (registro 0x54).
- Listas de excepciones de cable solo las cortas de Intel y SiS; VIA 686 y 596
  quedan en el modo prudente de su revisión. ALi: no se escribe en el puente norte.
- SATA de Intel en modo IDE: sin SStatus, así que no hay enchufe en marcha.
- ATAPI con DMADIR va por PIO.

## Pruebas
Ninguna todavía. Sin compilar ni probar en hardware (2026-12-26).
