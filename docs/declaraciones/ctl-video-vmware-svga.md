---
id: ctl-video-vmware-svga
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/vmware-svga
depende_de: [biblioteca, controlador, video-marco, comun-buses]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-vmware-svga

Módulo de la familia `video`; lo común está en [video-marco](video-marco.md).
Investigación: [I-086](../investigacion/externa/I-086.md).

## Qué hace y qué promete
VMware SVGA II (15ad:0405, también VMSVGA de VirtualBox) y SVGA3 (15ad:0406). En SVGA II lo
que cambia se avisa por el FIFO y el puntero es el de la gráfica (ARGB); en SVGA3 se miran las
escrituras (`TRACES`).

## Dónde tener más cuidado
El FIFO se llena: se espera a `BUSY` con plazo y se contesta el fallo.

### Lo que falta
- Una sola pantalla (sin screen objects ni topología), sin EDID ni 3D.
- Sin los búferes de órdenes (SVGA3 sin puntero); sin interrupciones ni barreras de FIFO.
- El tamaño que pide la ventana del anfitrión no se sigue mientras corre.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
