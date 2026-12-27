---
id: ctl-plataforma-dell-ddv
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/dell-ddv
depende_de: [controlador, plataforma, marcas, ctl-plataforma-wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-dell-ddv

## Qué hace y qué promete
Giro de ventiladores y temperaturas de las Dell por «DDV», solo lectura. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Versiones 2 y 3 del bloque.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Los datos de batería de DDV no se ofrecen.
