---
id: ctl-red-hv-netvsc
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/hv-netvsc
depende_de: [biblioteca, controlador, ctl-buses-hv-vmbus]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-hv-netvsc

Módulo de la familia `red` para el adaptador sintético de Hyper-V, un canal de VMBus.
Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
Acuerda la versión de NVS (6.1 a 1.1) y RNDIS, comparte un búfer de recepción de 15 MiB y uno
de envío de 1 MiB, envía por secciones de ese búfer (lo que no cabe va en páginas del canal),
suma de comprobación y TSO si el adaptador las da, VLAN, MTU hasta 9000, enlace y su velocidad,
filtro de recepción y suspender o reanudar.

## Dónde tener más cuidado
- El anfitrión escribe el búfer de recepción: cada mensaje se copia antes de leerlo y todo largo
  y desplazamiento se comprueba.
- Cada paquete de rangos se devuelve con su completado, o el anfitrión deja de recibir.

### Lo que falta
- Un solo canal: sin subcanales ni RSS.
- Sin la tarjeta virtual de SR-IOV: no se la pide.
- Sin juntar segmentos al recibir (RSC) ni agrupar varios paquetes por mensaje.
- El anfitrión no filtra por lista de grupos: con grupos se piden todos.
- No se cambia la MAC (la del conmutador).
- TSO solo si el adaptador lo da en IPv4 y en IPv6.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
