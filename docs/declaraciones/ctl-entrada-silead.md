---
id: ctl-entrada-silead
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/silead
depende_de: [biblioteca, controlador, tactil]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-silead

Módulo de la familia `entrada` ([entrada](entrada.md)): pantallas táctiles Silead GSL1680, 1688, 3670, 3675 y 3692. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Sube el firmware `silead/*.fw` (por omisión el del identificador) en cada
  arranque y al despertar; si falta, el fallo dice qué archivo.

## Lo que falta
- El firmware lo da cada fabricante del equipo y el nombre por modelo (tabla
  DMI) no se usa. No maneja la línea de encendido ni el lápiz.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
