---
id: ctl-almacenamiento-alcor
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/alcor
depende_de: [sdmmc, controlador]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-alcor

## Qué hace y qué promete
Lectores Alcor Micro AU6601, AU6621 y AU6625: tarjetas SD y MMC hasta SDR104.
Las transferencias múltiples de páginas enteras van por DMA desde un búfer
propio; lo demás, por el registro de datos.

## Se toca libremente
Los textos de `describir`.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
El hardware no tiene documentación: el orden y las pausas del encendido, y no
repetir la dirección de DMA, se respetan tal cual.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con un lector.

## Lo que falta
- Sin afinación (no se conocen registros de fase): SDR50 y SDR104 dependen de
  que el lector muestree bien; si hay errores seguidos, `sdmmc` baja la
  velocidad.
- DDR50, SDIO, Memory Stick y la luz: no se manejan.
- El ahorro del enlace se deja apagado; no se apaga en el puerto de arriba.
