---
id: ctl-entrada-remoto
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/remoto
depende_de: [controlador, entrada, camara]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-remoto

Módulo de la familia `entrada`: las teclas que publica otro servicio. Hoy, los mandos a
distancia de los sintonizadores de TV, que maneja [camara](camara.md).

## Qué hace y qué promete
- Se elige para el aparato `teclas` del bus `teclas-remotas` y ofrece un solo aparato de
  entrada, «Mando a distancia» (teclado y multimedia).
- Cada mensaje del canal (`controlador::familias::entrada::publicada`: página y uso de HID,
  y si se aprieta) sale como una tecla. Uno mal formado se descarta.
- Si el canal se cierra, se da por ausente y la interfaz se retira.

## Se toca libremente
El nombre del aparato.

## No tocar sin revisar
El formato del mensaje: lo usan este módulo y `camara`.

## Dónde tener más cuidado
Nada.

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| Probar con aparatos reales | — |
| Elegir qué hace cada tecla | llegan como teclas de HID, sin ajustes propios |

## Pruebas
Ninguna: sin compilar ni probar en hardware.
