---
id: ctl-video-displaylink
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/displaylink
depende_de: [biblioteca, controlador, video-marco, pantalla]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-displaylink

Módulo de la familia `video`; lo común está en [video-marco](video-marco.md).
Investigación: [I-086](../investigacion/externa/I-086.md).

## Qué hace y qué promete
DL-1x0 y DL-1x5 USB 2.0 (17e9, interfaz ff/00/00): EDID, modos de 16 bits, líneas cambiadas
comprimidas por repetición, límite de píxeles del descriptor del fabricante, apagado y
reanudación.

## Dónde tener más cuidado
Lo que se manda no se puede releer: si un envío falla, la siguiente copia va entera.

### Lo que falta
- DL-3xxx y posteriores (otra interfaz): cifrados y sin documentación; error claro.
- El servicio `video` no toma aparatos USB (el servicio `usb` no le publica los suyos a este módulo).
- Envíos en serie, sin cola de transferencias; solo 16 bits de color; sin sonido.
- Enchufar o quitar el monitor se nota al preguntar, sin aviso.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
