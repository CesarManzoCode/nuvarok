---
id: ctl-almacenamiento-virtio-blk
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/virtio-blk
depende_de: [biblioteca, controlador, comun-virtio]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-virtio-blk

Discos virtio (tipo 2), por `virtio-pci` o `virtio-mmio`, como módulo de la familia
`almacenamiento`. Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Una unidad por aparato: leer, escribir, vaciar, descartar, ceros y desgaste, según lo
  que ofrezca el anfitrión (tamaño de sector, solo lectura, topología, caché).
- Avisa si el anfitrión cambia el tamaño.
- Un pedido vencido o una cola rota reinician el aparato y repiten una vez lo que estaba
  en curso; si el reinicio no se confirma, nada se da por terminado.
- Al dormir espera lo pendiente y detiene el aparato; al volver lo arma de nuevo.

## Dónde tener más cuidado
- virtio no aborta pedidos: solo el reinicio asegura que el aparato dejó la memoria.
- Los sectores del protocolo son siempre de 512 bytes, aunque el disco diga otros.

### Lo que falta
- Varias colas (`VIRTIO_BLK_F_MQ`): el módulo atiende en un hilo y usa una.
- Borrado seguro y discos por zonas: no se aceptan.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
