---
id: ctl-entrada-precision
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/precision
depende_de: [controlador, hid]
decisiones: [D-029, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-precision

Módulo de la familia `entrada`: las pantallas táctiles USB de la tabla
`hid::rarezas` (26), que no marcan el contacto con el interruptor de punta. Los
paneles de precisión y las pantallas y lápices que cumplen los llevan
`ctl-entrada-hid-usb` y [ctl-entrada-hid-i2c](ctl-entrada-hid-i2c.md). Lo usa
[entrada](entrada.md). Investigación:
[I-082](../investigacion/externa/I-082.md).

## Lo que falta
No recibe aparatos mientras [usb](usb.md) tome para sí esas interfaces.

## Pruebas
Sin pruebas automáticas.
