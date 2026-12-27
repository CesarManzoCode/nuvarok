---
id: ctl-almacenamiento-rtsx-pci
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/rtsx-pci
depende_de: [sdmmc, controlador]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-rtsx-pci

## Qué hace y qué promete
Lectores Realtek por PCIe: RTS5209, 5229, 5227, 522A, 5249, 524A, 525A, 5260,
5261, 5228, 5264 y los de la familia 8411 (5286, 5287, 5289). Tarjetas SD y MMC
hasta SDR104, DMA, afinación, sobrecorriente, ahorro del enlace y SD Express.
Los identificadores se listan uno a uno: los vecinos son tarjetas de red.

## Se toca libremente
Los textos de `describir`.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
- `modelos.rs`: valores de resistencias, fuerzas y PHY de cada chip; no se
  comparten entre modelos sin mirar la fuente.
- `registros.rs` sale de las cabeceras de origen; no se edita a mano.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con un lector.

## Lo que falta
- DDR50, DDR52 y HS200: `modo` contesta «no está soportado».
- En lecturas largas y en las cortas la respuesta R1 llega en ceros; los errores
  de la tarjeta se ven con CMD13.
- SDIO y Memory Stick: no se manejan.
- El 5227 no baja el reloj tras un error de DMA.
- El modo de prueba de fábrica de SD Express y el desconectar el enlace en D3 no
  se hacen.
