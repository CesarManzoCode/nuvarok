---
id: ctl-modem-iosm
tipo: declaracion
capa: pieza
codigo: usuario/controladores/modem/iosm
depende_de: [controlador, biblioteca, modem]
decisiones: [D-011, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/modem/iosm/src/ipc.rs
    huella: ""
    motivo: "Los tubos apuntan a memoria del equipo: antes de soltarla se cierran y se apaga el IPC."
---

# ctl-modem-iosm

## Qué hace y qué promete
Intel XMM7560 (`8086:7560`): MBIM, AT y datos por su multiplexor. XMM7360 (`8086:7360`):
XMMRPC (datos y radio) con AT, y datos por el mismo multiplexor. Fuentes en [I-106](../investigacion/externa/I-106.md).

## Se toca libremente
Mensajes y textos.

## No tocar sin revisar
El orden de cierre de los tubos.

## Dónde tener más cuidado
Las tablas de los bloques ADB vienen del aparato y solo se recorren hacia delante.

## Lo que falta
- Que no se ha compilado ni probado.
- Grabar el firmware a un módem sin él (no es un arranque desde el equipo, sino una
  escritura en su memoria) y el volcado tras una caída.
- El sueño del enlace que dicta el `_DSM` del ACPI (aquí se avisa con un mensaje).
- Las tablas de nivel de cola (QLT) en la subida agrupada.

## Pruebas
No tiene.
