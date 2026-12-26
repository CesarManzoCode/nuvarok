---
id: ctl-almacenamiento-rtsx-usb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/rtsx-usb
depende_de: [sdmmc, controlador]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-rtsx-usb

## Qué hace y qué promete
Lectores Realtek por USB RTS5129, 5139 y 5179: tarjetas SD y MMC hasta SDR50,
por los puntos bulk, con seguro, sobrecorriente, afinación y desenchufe.

## Se toca libremente
La luz del lector.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
El orden de las colas de órdenes: si una queda a medias, hay que limpiar el
autómata, el DMA y los puntos antes de seguir.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con un lector.

## Lo que falta
- SDR104 y DDR50 no se anuncian; SDIO y Memory Stick no se manejan.
- Sin aviso de tarjeta: la inserción se ve al sondear.
- El ahorro de energía propio del chip (suspensión selectiva) no se usa.
- El servicio de discos solo carga aparatos PCI: hoy este módulo no arranca.
