---
id: ctl-almacenamiento-buslogic
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/buslogic
depende_de: [biblioteca, controlador, hba, scsi]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-buslogic

La SCSI BusLogic MultiMaster (104b:1040 y 104b:0140) que emulan VMware y VirtualBox, como
módulo de la familia `almacenamiento`; las unidades las lleva `hba`.
Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Buzones extendidos en orden estricto, hasta 30 órdenes a la vez con lista de tramos.
- Busca unidades en los 16 destinos; aborta órdenes y reinicia el adaptador.
- Al dormir reinicia el adaptador; al volver lo arma de nuevo.

## Dónde tener más cuidado
- Toda la memoria del adaptador va por debajo de 4 GiB.
- La causa de la interrupción se apaga en el adaptador antes de confirmar la línea.

### Lo que falta
- CDB de 16 bytes: la orden de este adaptador lleva hasta 12, así que un disco de más de
  2 TiB no se puede usar entero.
- No avisa de discos que se agreguen o quiten en marcha.
- Las tarjetas FlashPoint (104b:8130) no.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
