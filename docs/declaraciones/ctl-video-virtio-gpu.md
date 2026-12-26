---
id: ctl-video-virtio-gpu
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/virtio-gpu
depende_de: [biblioteca, controlador, video-marco, comun-virtio]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-virtio-gpu

Módulo de la familia `video`; lo común está en [video-marco](video-marco.md) y las colas en
[comun-virtio](comun-virtio.md).
Investigación: [I-086](../investigacion/externa/I-086.md).

## Qué hace y qué promete
virtio-gpu (tipo 16) en 2D: hasta 16 salidas, EDID, puntero de 64×64 y, si el aparato los ofrece,
«blobs» de memoria del huésped. Las imágenes viven en memoria del sistema y el anfitrión las tiene
como recursos; se vuelcan enteras. Sigue los cambios de pantallas y el pedido de reinicio; tras
dormir se negocia de nuevo.

## Dónde tener más cuidado
Las páginas que el anfitrión aún puede leer no se sueltan: si soltar un recurso falla, quedan fijadas.

### Lo que falta
- Sin 3D (virgl, venus): no se negocian esas características y no se ofrece aceleración.
- Sin recursos compartidos entre aparatos (UUID) ni blobs del anfitrión mapeables.
- El servicio `video` solo entrega aparatos PCI: hoy no le llega el aparato virtio.
- Las respuestas se esperan mirando la cola, sin interrupción ni barreras.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
