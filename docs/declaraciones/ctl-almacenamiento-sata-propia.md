---
id: ctl-almacenamiento-sata-propia
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/sata-propia
depende_de: [biblioteca, controlador, buses, ata, disco-ata, disco]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-sata-propia

Módulo de las controladoras SATA con registros propios. Investigación: I-103.

## Qué hace y qué promete
Silicon Image 3112/3512/3114 y 3124/3132/3131, NVIDIA nForce (nForce2 a MCP61),
Promise SATA150/SATAII y 20619, y Marvell 88SX50xx/60xx/70xx (también HighPoint y
Adaptec). Cada chip es un `Chip` de [disco-ata](disco-ata.md): detección,
enlace, DMA con su formato propio, errores con reinicio del puerto, enchufe en
marcha y reanudar.

## Se toca libremente
Las reglas de identificadores, con fuente.

## No tocar sin revisar
Los formatos de PRD, PRB, paquete de Promise y CRQB de Marvell.

## Dónde tener más cuidado
La errata de 15 sectores de algunos Seagate en el 3112; los puertos cruzados del Promise SATAII TX4.

### Lo que falta
- Sin ADMA ni SWNCQ en nForce, sin NCQ en ninguno, sin multiplicadores de puerto.
- Marvell: sin los ajustes de erratas del PHY (mv5 y mv6); sin TRIM (EDMA no lo
  lleva). Sil 3112 y Marvell no descartan.
- Promise: ATAPI solo por PIO.
- Marvell SoC y PCI-X: sin los ajustes de su bus.

## Pruebas
Ninguna todavía. Sin compilar ni probar en hardware (2026-12-26).
