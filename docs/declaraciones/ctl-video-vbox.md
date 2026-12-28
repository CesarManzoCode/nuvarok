---
id: ctl-video-vbox
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/vbox
depende_de: [biblioteca, controlador, video-marco]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-vbox

Módulo de la familia `video`; lo común está en [video-marco](video-marco.md).
Investigación: [I-086](../investigacion/externa/I-086.md).

## Qué hace y qué promete
VBoxVGA y VBoxSVGA (80ee:beef): varias pantallas por órdenes HGSMI con las pistas de tamaño
del anfitrión; la primera además por DISPI.
Avisa (`Conectores`) cuando VirtualBox pide otro tamaño de pantalla.

## Dónde tener más cuidado
La suma de la cola HGSMI incluye el desplazamiento: si no coincide, el anfitrión ignora la orden.

### Lo que falta
- Hoy no arranca: necesita los puertos 0x1ce y 0x3d0 (recurso «puertos»), que el servicio no
  entrega; contesta ese error.
- Sin puntero del anfitrión, sin avisos de cambio de tamaño (se miran al preguntar), sin VBVA
  ni 3D.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
