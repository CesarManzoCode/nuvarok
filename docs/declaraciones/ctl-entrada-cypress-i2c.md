---
id: ctl-entrada-cypress-i2c
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/cypress-i2c
depende_de: [biblioteca, controlador, tactil]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-cypress-i2c

Módulo de la familia `entrada` ([entrada](entrada.md)): paneles Cypress (generaciones 3, 5 y 6) por I²C. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Contactos, presión y botones.

## Lo que falta
- Un aparato solo con `cypress,cyapa` se detecta solo si es de la generación 3;
  los demás contestan `NoSoportado`. No actualiza firmware.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
