---
id: ctl-plataforma-lg
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/lg
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-lg

## Qué hace y qué promete
LG por `LGEX0820`: teclas, luz del teclado, perfiles por modo de ventilador y cuidado de la carga (80 o 100). Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Las teclas se interceptan con `OREP`.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- No se ofrece el espacio de direcciones ACPI 0x8F que el firmware puede pedir.
- Luz del panel táctil, bloqueo de Fn, carga por USB y modo lectura: no se ofrecen.
