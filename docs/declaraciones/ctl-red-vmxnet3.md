---
id: ctl-red-vmxnet3
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/vmxnet3
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-vmxnet3

Módulo de la familia `red` para el adaptador vmxnet3 de VMware (PCI 15ad:07b0).
Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
Una cola de envío y una de recepción: suma de comprobación y TSO al enviar, suma comprobada
al recibir, VLAN (quitar y poner etiqueta, tabla de filtrado), multidifusión (32 direcciones;
más, todas), promiscuo, MAC propia, MTU hasta 9000, enlace, estadísticas del anfitrión, error
de cola (se arma de nuevo) y suspender o reanudar.

## Dónde tener más cuidado
- El aparato escribe los anillos de completado: la fase (`fase`) dice qué entrada es nueva y todo
  índice que trae se acota.
- Los búferes de envío son propios (se copia); no se suelta memoria sin `DISABLE` y `RESET`.

### Lo que falta
- Una sola cola por sentido: sin RSS ni varias colas.
- Sin LRO ni recepción con cabeceras separadas, sin moderación propia de interrupciones (la
  adaptativa del aparato) y sin VXLAN/Geneve.
- TSO sobre tramas con etiqueta VLAN dentro de los datos: la etiqueta se pasa aparte.
- Sin despertar por red: `despertar_con` contesta que no se puede.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
