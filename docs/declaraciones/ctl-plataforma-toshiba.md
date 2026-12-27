---
id: ctl-plataforma-toshiba
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/toshiba
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-toshiba

## Qué hace y qué promete
Toshiba y dynabook por `TOS*`: teclas, giro, límite de carga al 80 %, luces de adorno, panel táctil y radio de la red móvil (solo se escribe). Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Un método de seis registros; el primero de la respuesta es el resultado. La interfaz SCI se abre y se cierra en cada uso.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Toshiba no publica por ninguna fuente hallada cómo se manda su wifi: no se ofrece. El Bluetooth (`TOS6205`) no se ha probado en un equipo.
- Luz del teclado, método de enfriamiento, el wifi y el bluetooth, y carga por USB: no se ofrecen.
- El bloque WMI de Toshiba y su Bluetooth: no se manejan.
