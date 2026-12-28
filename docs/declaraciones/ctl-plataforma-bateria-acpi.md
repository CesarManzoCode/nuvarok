---
id: ctl-plataforma-bateria-acpi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/bateria-acpi
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-bateria-acpi

## Qué hace y qué promete
Baterías y adaptadores de corriente. Fuentes en [I-083](../investigacion/externa/I-083.md).

- `PNP0C0A`: `_BIX` o `_BIF`, `_BST`, `_STA` y el aviso `_BTP`.
- `ACPI0003`: `_PSR`.
- `sbs,sbs-battery`: batería inteligente en un I²C.
- Orden: `AvisoBateria`.

## Se toca libremente
Textos.

## No tocar sin revisar
0xFFFFFFFF es «no se sabe», no una cantidad; la unidad (mWh o mAh) la dice la batería.

## Dónde tener más cuidado
Las posiciones de `_BIX` van una más allá que las de `_BIF`.

## Pruebas
Ninguna: sin probar en hardware.

## Lo que falta
- Batería en el SMBus del controlador embebido (`ACPI0002`): no hay cómo llegar a él.
- SBS: sin gestor de baterías ni cargador inteligente.
