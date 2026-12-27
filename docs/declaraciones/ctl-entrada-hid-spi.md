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

## Lo que falta
- Las versiones anteriores del protocolo (Surface Pro X, Laptop 3:
  `MSHW0134`, `MSHW0162`, `MSHW0235`).
- Habla en un hilo: un aparato que exija dos o cuatro no contesta.
- ITHC e IPTS (toque de Surface Pro y Laptop de Intel): entregan mapas de calor
  que hay que procesar; no hay módulo.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
