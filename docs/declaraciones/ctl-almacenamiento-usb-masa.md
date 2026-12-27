---
id: ctl-almacenamiento-usb-masa
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/usb-masa
depende_de: [usb-almacen, controlador, scsi]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-usb-masa

## Qué hace y qué promete
Bulk-Only, CBI y CB; subclases SCSI y las de órdenes de 12 bytes; varias
unidades lógicas y lectores de varias ranuras; preparaciones propias de algunos
puentes; y el cambio de modo de los aparatos que arrancan como disco de
instalación (tabla generada de usb-modeswitch-data, I-104).

De 8/6/50, las memorias las toma antes la clase interna del servicio `usb`
(`usuario/usb/src/clases/masa.rs`): de una puede haber arrancado el sistema. Lo
demás lo deja ella (declaración [usb](usb.md)) y llega aquí. No pelean: el servicio
`usb` no publica una interfaz mientras su clase la tiene.

## Se toca libremente
La tabla de modos (`usb-almacen`, `modo_tabla.rs`; se vuelve a generar, no se edita a
mano).

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
Un mensaje de cambio de modo se manda a un aparato por su identificador: una
fila equivocada toca un disco de verdad.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con un aparato.

## Lo que falta
- Un lector de varias ranuras cuyo nombre no lo dice, con tarjeta en la primera, lo
  sigue tomando la clase interna y solo se ve esa ranura.
- El cambio de modo compara los filtros de texto por contención, y cubre lo que
  la tabla trae; los demás mecanismos propios de usb_modeswitch, no.
- Protocolos propios de fabricante (0x80 en adelante, ISD200 y demás): contesta
  «no está soportado».
