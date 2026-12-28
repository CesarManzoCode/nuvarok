---
id: ctl-red-xen-netfront
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/xen-netfront
depende_de: [biblioteca, controlador, ctl-buses-xen, xen-anillo]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-xen-netfront

La red paravirtual de Xen, módulo de la familia `red` para el aparato `xen`/`vif`.
Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Conecta con el dorso por XenBus, con hasta dos colas (`multi-queue`), cada una con dos anillos
  de 256 entradas, un puerto de sucesos y páginas propias concedidas; se recibe y se envía
  copiando.
- Recibe tramas de varias páginas; envía con suma de TCP y UDP y con segmentación TCP de IPv4 e
  IPv6 si el dorso las anuncia.
- MTU hasta 9000 si el dorso admite varias entradas por trama; estado del enlace por `carrier`.
- Vuelve a conectar al despertar y si el dorso se reinicia; al irse el aparato, lo suelta.

## Dónde tener más cuidado
- El dorso escribe los anillos: índices, números de búfer, desplazamientos y largos se comprueban.
- Memoria que el dorso no soltó no se vuelve a usar.

### Lo que falta
- Dos colas como mucho (cada una ocupa 514 entradas de la tabla de permisos) y un solo puerto
  para envío y recepción de cada una; sin elegir el reparto por resumen del dorso.
- No pide recibir segmentos grandes ni filtra multidifusión en el dorso.
- Sin filtro, modo promiscuo, VLAN en el aparato ni cambio de MAC (Xen no los ofrece así).
- La velocidad del enlace no se sabe.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
