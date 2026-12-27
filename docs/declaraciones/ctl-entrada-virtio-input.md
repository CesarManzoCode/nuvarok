---
id: ctl-entrada-virtio-input
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/virtio-input
depende_de: [biblioteca, controlador, comun-virtio, evdev]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-virtio-input

virtio-input como módulo de la familia `entrada`: cada aparato virtio es un aparato de
entrada. Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Teclado, teclas de multimedia, ratón relativo o absoluto, rueda fina, pantalla táctil de
  uno o varios dedos, lápiz y mando, según lo que el aparato declare.
- Luces del teclado por la cola de estado.
- Si el aparato pide reinicio se rearma y avisa de sucesos perdidos; duerme y despierta.

## Dónde tener más cuidado
- Los sucesos se juntan hasta `SYN_REPORT`; tras `SYN_DROPPED` no se cree nada hasta el
  siguiente.

### Lo que falta
- Fuerza y vibración: virtio-input no las define.
- Al perderse sucesos, lo que siga apretado no se vuelve a decir hasta que cambie.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
