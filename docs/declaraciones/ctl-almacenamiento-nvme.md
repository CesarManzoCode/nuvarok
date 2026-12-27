---
id: ctl-almacenamiento-nvme
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/nvme
depende_de: [biblioteca, controlador, disco, nvme]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-nvme

Módulo de los SSD NVMe conectados por PCI Express: clase 01/08/02 de cualquier
fabricante y los de Apple `106b:2001`, `2003` y `2005`. Lo carga [disco](disco.md).

## Qué hace y qué promete
Une el aparato PCI (`EnlacePci`) con la biblioteca [nvme](nvme.md), que lo hace todo.

## Se toca libremente
Las reglas. Una rareza de un modelo va en la biblioteca.

## No tocar sin revisar
Nada propio: ver [nvme](nvme.md).

## Dónde tener más cuidado
La máquina de César no tiene NVMe: solo se puede probar en otra o emulado.

### Lo que falta
Lo que dice [nvme](nvme.md).

## Pruebas
La sección «discos» de [inicio](inicio.md), si hay uno. Sin compilar ni probar.
