---
id: ctl-entrada-hid-usb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/hid-usb
depende_de: [controlador, hid]
decisiones: [D-029, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-hid-usb

Módulo de la familia `entrada`: cualquier interfaz HID de USB (regla por clase
3), con todo lo de [hid](hid.md). Lo usa [entrada](entrada.md).

## Lo que falta
No recibe aparatos mientras [usb](usb.md) tome para sí toda interfaz HID con
punto de interrupción de entrada.

## Pruebas
Sin pruebas automáticas.
