---
id: ctl-video-hyperv
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/hyperv
depende_de: [biblioteca, controlador, video-marco]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-hyperv

Módulo de la familia `video`; lo común está en [video-marco](video-marco.md).
Investigación: [I-086](../investigacion/externa/I-086.md).

## Qué hace y qué promete
El protocolo del video sintético (versión 3.5 o 3.2): resoluciones y EDID, lugar de la
memoria de video, situación, rectángulos cambiados y puntero escondido. Se engancha solo al
canal del VMBus, en las dos generaciones de máquina: la memoria de video (16 MiB) va en un
tramo de direcciones que da el canal (`CanalVmbus::pedir_tramo_mmio`, ver
[ctl-buses-hv-vmbus](ctl-buses-hv-vmbus.md)). El adaptador PCI 1414:5353 de la primera
generación no se toma: sigue con la imagen del firmware hasta que el canal pone la suya.

## Dónde tener más cuidado
Ninguna parte se ha podido ejecutar.

### Lo que falta
- Sin comprobar que en la primera generación el anfitrión acepte la memoria de video fuera del
  BAR 0 del adaptador PCI: ahí contesta «no tomó la dirección» y queda la imagen del firmware.
- Sin varias salidas y sin el puntero de la gráfica.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
