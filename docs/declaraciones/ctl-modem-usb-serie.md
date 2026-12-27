---
id: ctl-modem-usb-serie
tipo: declaracion
capa: pieza
codigo: usuario/controladores/modem/usb-serie
depende_de: [controlador, biblioteca, modem]
decisiones: [D-011, D-031]
errores: []
zonas_protegidas: []
---

# ctl-modem-usb-serie

## Qué hace y qué promete
Los puertos de órdenes AT: CDC-ACM y las interfaces propias de los fabricantes de módems
(solo la que contesta `OK` a `AT`). Sin camino de datos: la conexión va por PPP
([modem](modem.md)).

## Se toca libremente
Mensajes y textos.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
Sondear escribe en el puerto: solo se hace en los fabricantes de la tabla.

## Lo que falta
- Que no se ha compilado ni probado.
- Contadores de datos.

## Pruebas
No tiene.
