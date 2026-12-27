---
id: comun-broadcom
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/broadcom
depende_de: [controlador]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# comun-broadcom

## Qué hace y qué promete
Lo que repiten los módulos de Ethernet Broadcom: validar y convertir la MAC (o
inventar una local al azar), CRC-32 para las tablas de grupos y el análisis de
las cabeceras Ethernet/IP/TCP para la segmentación (`Tcp`). No toca hardware.
Ante cabeceras que no caben o no son TCP, `Tcp::leer` devuelve `None`.

## Se toca libremente
Todo.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
Las tramas vienen de fuera: cada largo se comprueba antes de indexar.

## Pruebas
No tiene.
