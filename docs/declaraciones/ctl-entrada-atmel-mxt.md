---
id: ctl-entrada-atmel-mxt
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/atmel-mxt
depende_de: [biblioteca, controlador, tactil]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-atmel-mxt

Módulo de la familia `entrada` ([entrada](entrada.md)): Atmel maXTouch, pantallas y paneles. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Lee la tabla de objetos con su CRC y usa T5, T44, T9 o T100, T15, T19, T7 y
  T6; el botón de los Chromebook va en T19.

## Lo que falta
No sube configuración ni firmware.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
