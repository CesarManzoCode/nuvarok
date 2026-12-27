---
id: ctl-buses-xen
tipo: declaracion
capa: pieza
codigo: usuario/controladores/buses/xen
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-buses-xen

Los buses de Xen, como módulo de la familia `buses` para el aparato de plataforma PCI
5853:0001 o 5853:0002. Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- XenStore por su anillo y su puerto: leer, listar, escribir en transacciones y vigilar.
- Publica cada aparato de `device/` como `Ofrecido::Xen` (lugar `tipo/número`) y avisa de los
  que aparecen y se van.
- A cada controlador le da: sus claves y las de su dorso, el aviso de cambio de estado del
  dorso, la concesión de páginas suyas (tabla de permisos versión 1) y puertos de sucesos.
- Apagar y reiniciar cuando el anfitrión lo pide por `control/shutdown`: lo pide a quien
  decide la energía.
- Al dormir queda quieto; al despertar rehace XenStore, la tabla y las vigilancias. Los
  puertos y concesiones los rehace cada controlador.

## Dónde tener más cuidado
- Memoria que el dorso todavía usa no se revoca ni se devuelve.
- Las claves que pide un controlador no salen de su aparato ni del dorso.
- Lo que llega por el anillo se comprueba: largos y números de pedido.

### Lo que falta
- Sin DMA por concesiones bajo una IOMMU: usa el dominio sin traducción.
- Sin el globo de memoria de Xen (`memory/target`), sin la suspensión pedida por
  `control/shutdown` y sin la hora de Xen.
- Tabla de permisos versión 1 y puertos de sucesos de dos niveles (los pone el núcleo).
- En PVH, que no tiene el aparato PCI de plataforma, no se carga.
- No desenchufa los aparatos emulados: la red puede aparecer dos veces.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
