---
id: ctl-periferico-ch34x
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/ch34x
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-periferico-ch34x

## Qué hace y qué promete

Puentes WCH: CH340/CH341 (un canal) y la familia CH342, CH343, CH344, CH347, CH910x,
CH9111, CH9114, CH346 y CH9433 (uno a cuatro canales). La segunda se identifica por
producto y por lo que contesta al pedido de versión.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Lista de identificadores.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Las reglas de los compuestos fijan el número de interfaz para no tomar las que no son serie.

### Lo que falta
- Nada se compiló ni se probó.
- Antes de la versión 0x30, el CH34x solo 8N1: otro formato da `NoSoportado`.
- Una parada y media, y control de flujo que no sea RTS/CTS: `NoSoportado`.
- SPI, I²C y JTAG de CH341, CH347 y CH346.

## Pruebas
Ninguna propia.
