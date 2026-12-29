---
id: ctl-modem-usb-serie
tipo: declaracion
capa: pieza
codigo: usuario/controladores/modem/usb-serie
depende_de: [controlador, biblioteca, modem]
decisiones: [D-011, D-031]
errores: [E-432]
zonas_protegidas: []
---

# ctl-modem-usb-serie

## Qué hace y qué promete
Los puertos de órdenes AT: CDC-ACM y las interfaces propias de los fabricantes de módems
(solo la que contesta `OK` a `AT`). Un CDC-ACM además tiene que dar su fabricante o su modelo
(`AT+CGMI`, `AT+CGMM`): un celular con el puerto cerrado contesta `OK` y rechaza lo demás, y no se
toma ([E-432](../errores/E-432.md)). El que no es de un módem se descarta con `Causa::NoEsSuyo`. Sin camino de datos: la conexión va por PPP
([modem](modem.md)).

## Se toca libremente
Mensajes y textos.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
Sondear escribe en el puerto: se hace en los fabricantes de la tabla y en todo CDC-ACM.

## Lo que falta
- Que no se ha probado con un módem.
- Contadores de datos.

## Pruebas
No tiene.
