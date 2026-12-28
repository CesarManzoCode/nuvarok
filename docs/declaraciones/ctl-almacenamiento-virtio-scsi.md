---
id: ctl-almacenamiento-virtio-scsi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/virtio-scsi
depende_de: [biblioteca, controlador, comun-virtio, hba, scsi]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-virtio-scsi

La controladora virtio-scsi (tipo 8) como módulo de la familia `almacenamiento`; las
unidades las lleva `hba`. Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Busca unidades en todos los destinos con REPORT LUNS y se entera por la cola de sucesos
  de las que aparecen, se van o cambian.
- Aborta órdenes vencidas y reinicia unidades por la cola de control; si hace falta,
  reinicia el aparato entero.
- Al dormir detiene el aparato; al volver lo arma de nuevo y vuelve a mirar.

## Dónde tener más cuidado
- El anfitrión escribe el byte de respuesta: se deja en un valor de fallo antes de mandar.

### Lo que falta
- Varias colas de órdenes: usa una.
- Protección de datos T10 y órdenes en los dos sentidos: no se aceptan.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
