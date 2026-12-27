---
id: ctl-plataforma-apple
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/apple
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-apple

## Qué hace y qué promete
Mac con Intel por el SMC: temperaturas, ventiladores y luz del teclado. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
En un ventilador solo se sube el mínimo, nunca bajo el de fábrica; se repone al dormir. El mínimo de fábrica se lee al arrancar: si el módulo se reinicia con uno subido, toma ese.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Mac con chip T2 (SMC en memoria): no se manejan.
- El conmutador de gráfica lo lleva [apple-gmux](ctl-plataforma-apple-gmux.md).
