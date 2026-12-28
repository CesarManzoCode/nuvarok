---
id: ctl-integracion-virtio-fs
tipo: declaracion
capa: pieza
codigo: usuario/controladores/integracion/virtio-fs
depende_de: [biblioteca, controlador, comun, comun-virtio]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-integracion-virtio-fs

virtio-fs (virtio 1.3, 5.11): una carpeta del anfitrión, con FUSE sobre las colas.
[integracion](integracion.md); datos en [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Presenta la carpeta con su etiqueta y la sirve entera como sistema de archivos: leer,
  escribir, crear, renombrar, enlaces, permisos, fechas y espacio libre.
- Los errores del anfitrión se traducen a los del sistema de archivos.

## Dónde tener más cuidado
- Cada respuesta se comprueba en largo y número de pedido antes de usarla.

### Lo que falta
- Atributos extendidos, cerrojos y la ventana de memoria compartida (DAX).
- Aviso de cambios del anfitrión.
- El `FORGET` de un nodo solo se manda al liberar un huérfano: el anfitrión acumula las
  cuentas de lo consultado hasta desmontar.
- Una sola cola de pedidos.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
