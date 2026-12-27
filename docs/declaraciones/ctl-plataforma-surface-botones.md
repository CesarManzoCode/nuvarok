---
id: ctl-plataforma-surface-botones
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/surface-botones
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-surface-botones

## Qué hace y qué promete
Botones de encendido, inicio y volumen de las Surface: por avisos en las Pro 3, Pro 4 y Book; por GPIO en las Pro (2017) y Book 2. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
La revisión sale de `_DSM`; las líneas van a tierra.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- El aviso 0xC8 (modo tableta) no se atiende.
