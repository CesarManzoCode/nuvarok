---
id: ctl-plataforma-lenovo-ideapad
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/lenovo-ideapad
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-lenovo-ideapad

## Qué hace y qué promete
IdeaPad, Yoga y ThinkBook por `VPC2004`: teclas, luz del teclado, modo de conservación y perfiles o modo de ventilador. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
El buzón `VPCW`/`VPCR` se espera con plazo.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Cámara, panel táctil y radios: solo se describen; no hay parte de interruptor.
