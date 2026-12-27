---
id: ctl-entrada-elants
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/elants
depende_de: [biblioteca, controlador, tactil]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-elants

Módulo de la familia `entrada` ([entrada](entrada.md)): pantallas táctiles Elan (eKTH) por I²C. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Contactos con su presión y tamaño; duerme y despierta.

## Lo que falta
- No actualiza firmware; un chip en modo de arranque da fallo.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
