---
id: ctl-entrada-apple-usb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/apple-usb
depende_de: [biblioteca, controlador, tactil]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-apple-usb

Módulo de la familia `entrada` ([entrada](entrada.md)): paneles de MacBook (Wellspring 1 a 9) y Magic Trackpad 2 por USB. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Los pone en modo de dedos y los devuelve al suspender; hasta 16 contactos,
  presión, tamaño y botón, también el suelto de los primeros modelos.

## Lo que falta
- Magic Trackpad por Bluetooth y el primero (`05ac:030e`), que solo es
  Bluetooth.
- Las superficies se anuncian sin resolución salvo el Magic Trackpad; los paneles
  anteriores a 2008 (`appletouch`) no están.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
