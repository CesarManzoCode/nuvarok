---
id: ctl-buses-virtio-vsock
tipo: declaracion
capa: pieza
codigo: usuario/controladores/buses/virtio-vsock/
depende_de: [biblioteca, controlador, comun-virtio]
decisiones: [D-011, D-021, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-buses-virtio-vsock

## Qué hace y qué promete
El socket virtio con el anfitrión (virtio 1.3, 5.10). El huésped escucha en el puerto 1024; la conexión que abra el anfitrión (CID 2) se ofrece como puerto serie (`vsock1024`), con el control de flujo por crédito. Poner DTR en falso cierra la conexión; `cd` dice si hay una. Fuentes: [I-084](../investigacion/externa/I-084.md).

## Se toca libremente
El espacio que se anuncia y los búferes.

## No tocar sin revisar
- Los datos solo salen si el otro lado anunció espacio.

## Lo que falta
- Sockets de máquina virtual para los programas: no hay familia ni llamada; por eso no hay conexiones salientes, más puertos ni más de una conexión a la vez.
- `SEQPACKET`.

## Pruebas
Ninguna: hace falta un anfitrión virtio.
