---
id: ctl-red-igc
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/igc
depende_de: [biblioteca, controlador, intel-gbe]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-igc

Módulo de la familia `red`; el motor y lo común están en [intel-gbe](intel-gbe.md).
Investigación: [I-076](../investigacion/externa/I-076.md).

## Qué hace y qué promete
I225, I226 e I221-V: 10/100/1000/2500, 4 colas con MSI-X, EEE, MTU 9216, despertar por red.

## Dónde tener más cuidado
Las primeras revisiones del I225 tienen erratas de enlace a 2500 que no se compensan.

### Lo que falta
- NVM propia: la MAC sale de `RAL0` (si no, una al azar, y lo dice).
- Sin PTP ni las colas con horario (TSN); no se actualiza el firmware del chip.
- Fijar 1000 o 2500 sin autonegociar no existe: contesta error.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
