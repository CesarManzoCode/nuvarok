---
id: ctl-entrada-raydium
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/raydium
depende_de: [biblioteca, controlador, tactil]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-raydium

Módulo de la familia `entrada` ([entrada](entrada.md)): pantallas táctiles Raydium por I²C. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Contactos; duerme y despierta.

## Lo que falta
- Un chip en su cargador de arranque da fallo: no se le sube firmware.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
