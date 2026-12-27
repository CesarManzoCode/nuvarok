---
id: ctl-plataforma-alienware
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/alienware
depende_de: [controlador, plataforma, marcas, ctl-plataforma-wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-alienware

## Qué hace y qué promete
Alienware y Dell G por «WMAX»: perfiles térmicos, giro y temperaturas. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Solo se ofrecen los recursos que el firmware enumera.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- G-Mode, refuerzo de ventiladores, luces (también las del bloque viejo) y HDMI: no se ofrecen.
