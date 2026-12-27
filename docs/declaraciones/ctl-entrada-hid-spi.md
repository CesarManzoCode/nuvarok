---
id: ctl-entrada-hid-spi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/hid-spi
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-hid-spi

Módulo de la familia `entrada` ([entrada](entrada.md)): HID sobre SPI 3.0 (`PNP0C51`). Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Direcciones y códigos por el `_DSM`; reinicio, descriptores, informes,
  características y salidas; duerme y despierta. El resto es [hid](hid.md).
- `surface.rs`: la versión anterior del protocolo, la de Surface Pro X y Laptop 3
  (`MSHW0134`, `MSHW0162`, `MSHW0235`).

## Lo que falta
- Los mapas de calor del Surface Pro X (informes 0x0A y 0x3C) tienen otro formato
  que el que procesa [hid](hid.md): su toque de dedos no sale.
- Habla en un hilo: un aparato que exija dos o cuatro no contesta.
- El toque de los Surface de Intel no pasa por aquí: lo llevan
  [ctl-entrada-ipts](ctl-entrada-ipts.md) e [ctl-entrada-ithc](ctl-entrada-ithc.md).

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
