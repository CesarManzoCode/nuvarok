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
memoria de video, situación, rectángulos cambiados y puntero escondido.

## Dónde tener más cuidado
Ninguna parte se ha podido ejecutar.

### Lo que falta
- No muestra nada. El anfitrión necesita la dirección física de la memoria de video y ni
  `CanalVmbus` ni el servicio dan una: se contesta antes de abrir el canal y queda la imagen del
  firmware. Falta en la base una forma de pedir memoria de video con su dirección física; con
  eso solo cambia `memoria_de_video`.
- Primera generación (PCI 1414:5353): el BAR y el canal llegan como aparatos distintos; error claro.
- El servicio `video` solo entrega aparatos PCI: el canal tampoco le llega.
- Sin varias salidas y sin el puntero de la gráfica.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
