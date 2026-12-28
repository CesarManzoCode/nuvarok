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
fijos y las interrupciones 14 y 15 del modo compatible, que concede
[disco](disco.md) a un IDE de cualquier fabricante (con ella ve también el
puente sur de VIA y SiS). Si el firmware dejó esos puertos escritos en los BAR, se
toman por ellos. La interrupción solo despierta antes: manda el estado del canal, y sin
ella se sondea (2026-12-27). Programa los modos PIO, DMA y UDMA de Intel (PIIX,
ICH y sus SATA), AMD, nForce, VIA, SiS, ALi y ATI IXP; en los demás respeta lo
que dejó el firmware. Cada canal es un chip aparte de [disco-ata](disco-ata.md): una orden
larga en uno no detiene al otro (2026-12-27, sin compilar ni probar). Lo de los discos lo hace [disco-ata](disco-ata.md).

## Se toca libremente
Las tablas de tiempos de un chip, cotejándolas con su fuente.

## No tocar sin revisar
Los registros de configuración de cada chip: un tiempo mal puesto corrompe datos.

## Dónde tener más cuidado
Con un cable de 40 hilos no se pasa de UDMA2; la detección de cable depende del chip.

### Lo que falta
- SiS: no se hace la detección del puente sur escondido (registro 0x54).
- Listas de excepciones de cable solo las cortas de Intel y SiS; VIA 686 y 596
  quedan en el modo prudente de su revisión. ALi: no se escribe en el puente norte.
- SATA de Intel en modo IDE: sin SStatus, así que no hay enchufe en marcha.
- En modo nativo no se usa la INTx: se sondea.
- ATAPI con DMADIR va por PIO.
- Los dos aparatos de un mismo canal comparten el cable: van de a uno.

## Pruebas
Ninguna todavía. Sin compilar ni probar en hardware (2026-12-26).
