---
id: ctl-almacenamiento-usb-uas
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/usb-uas
depende_de: [usb-almacen, controlador, scsi]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-usb-uas

## Qué hace y qué promete
USB Attached SCSI con corrientes en SuperSpeed y READ/WRITE READY en alta
velocidad; aborta una orden con ABORT TASK, luego LOGICAL UNIT RESET y luego
reinicio del puerto. Los puentes que no pueden con UAS, o el aparato cuyo UAS no
arranca, se manejan por Bulk-Only. La clase interna del servicio `usb` deja toda
interfaz que ofrezca UAS en una alterna ([usb](usb.md)).

## Se toca libremente
Los puentes exceptuados, con su fuente.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
Las etiquetas y las corrientes: confundir una respuesta con la de otra orden
corrompe datos.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con un aparato.

## Lo que falta
- Nada que se conozca.
