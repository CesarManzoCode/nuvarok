---
id: ctl-integracion-spice
tipo: declaracion
capa: pieza
codigo: usuario/controladores/integracion/spice
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-integracion-spice

El agente de SPICE (QEMU/KVM), por el puerto `com.redhat.spice.0` que
[ctl-buses-virtio-console](ctl-buses-virtio-console.md) ofrece como servicio del anfitrión.
[integracion](integracion.md); datos en [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Portapapeles de texto a pedido, en las dos direcciones.
- Tamaño de la ventana: monitores que pide el anfitrión.
- Recibe los archivos arrastrados (o enviados) desde la ventana.

## Dónde tener más cuidado
- El flujo llega en trozos con cualquier corte: se junta hasta tener mensajes enteros, con
  tope; si no tiene sentido se descarta todo.

### Lo que falta
- Carpetas compartidas de SPICE (WebDAV, puerto `org.spice-space.webdav.0`): en QEMU las da
  [virtio-fs](ctl-integracion-virtio-fs.md).
- Imágenes en el portapapeles, la selección primaria y el volumen del sonido.
- El puntero por el agente (lo da la tableta USB o virtio).
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
