---
id: ctl-plataforma-acer
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/acer
depende_de: [controlador, plataforma, marcas, ctl-plataforma-wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-acer

## Qué hace y qué promete
Acer por WMI: teclas; en Predator y Nitro, perfiles, giro y temperaturas; límite de carga por el bloque de batería; en las anteriores (AMW0 y WMID), las radios. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
El límite es 80 o 100. Las radios de las anteriores se escriben en parte por el controlador embebido.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Mando de ventiladores, sobrevoltaje y luces: no se ofrecen.
- De los bloques viejos, lo que no son radios (brillo, luz de correo).
