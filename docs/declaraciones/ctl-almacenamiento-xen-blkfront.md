---
id: ctl-almacenamiento-xen-blkfront
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/xen-blkfront
depende_de: [biblioteca, controlador, ctl-buses-xen, xen-anillo]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-xen-blkfront

El disco paravirtual de Xen (`vbd`), como módulo de la familia `almacenamiento`.
Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Conecta por XenBus con un anillo de 32 pedidos y hasta 32 páginas por pedido
  (descriptores indirectos si el dorso los admite).
- Leer, escribir, vaciar y descartar según lo que publique el dorso; avisa si cambia el
  tamaño.
- Un pedido vencido o un anillo sin sentido cierran la conexión, abren otra y repiten una
  vez lo que estaba dentro.
- Al dormir desconecta; al volver conecta de nuevo.

## Dónde tener más cuidado
- Los datos se copian a páginas propias ya concedidas; una concesión que no se puede
  retirar deja esa memoria sin reutilizar.
- El dorso escribe el anillo: cada respuesta se copia y su número se comprueba.

### Lo que falta
- Una sola cola y un anillo de una página.
- Concesiones persistentes, borrado seguro y barreras.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
