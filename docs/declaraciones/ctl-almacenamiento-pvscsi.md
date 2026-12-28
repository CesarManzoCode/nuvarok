---
id: ctl-almacenamiento-pvscsi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/pvscsi
depende_de: [biblioteca, controlador, hba, scsi]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-pvscsi

El SCSI paravirtual de VMware (15ad:07c0), como módulo de la familia `almacenamiento`; las
unidades las lleva `hba`. Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Anillos de pedidos, respuestas y avisos; hasta 60 órdenes a la vez con lista de tramos.
- Busca unidades en los destinos que diga el adaptador y vuelve a mirar cuando avisa que
  agregó o quitó una.
- Aborta, reinicia un aparato o el bus y vuelve a armar los anillos.
- Al dormir reinicia el adaptador, que así suelta la memoria; al volver lo arma de nuevo.

## Dónde tener más cuidado
- Sin error del adaptador la cuenta de bytes movidos no se usa.
- El contexto de una respuesta es la ranura más uno: se comprueba antes de usarlo.

### Lo que falta
- Umbral de avisos del anfitrión, anillos de más páginas y CDB de más de 16 bytes.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
