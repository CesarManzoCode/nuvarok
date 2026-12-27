---
id: ctl-sonido-bluetooth
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/bluetooth
depende_de: [biblioteca, controlador, puente-bluetooth]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-bluetooth

Módulo de la familia `sonido` para el audio por Bluetooth. Lo usa
[sonido](sonido.md). Los perfiles y los códecs están en
[bluetooth](bluetooth.md); investigación:
[I-115](../investigacion/externa/I-115.md).

## Qué hace y qué promete

Una tarjeta por aparato (o por conjunto de LE Audio, o por la difusión propia):
[bluetooth](bluetooth.md) dice sus puntos, con la frecuencia y los canales del
códec en uso, y el módulo solo mueve PCM de 16 bits por
[puente-bluetooth](puente-bluetooth.md). El avance de la reproducción lo dice el
servicio. Si el aparato tiene volumen propio se le manda; si no, lo aplica
`sonido`. Si el canal se cierra o el servicio declara una avería, el flujo se da
por caído.

## Se toca libremente
Plazos y tope de captura.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- El primer mensaje del servicio es la lista de puntos: sin ella no arranca.
- Un punto conserva su número mientras no cambien frecuencia y canales: si
  cambian, los flujos abiertos se dan por caídos.

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| Probar con aparatos reales | — |
| Más de una frecuencia por punto | solo la del códec en uso |

## Pruebas
Ninguna.
