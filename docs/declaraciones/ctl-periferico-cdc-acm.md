---
id: ctl-periferico-cdc-acm
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/cdc-acm
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-periferico-cdc-acm

## Qué hace y qué promete

La clase estándar CDC-ACM: módems, placas y teléfonos. Interfaz de control con sus avisos y
de datos unidas por el descriptor de unión, o una sola con los tres puntos. Regla de clase
con preferencia baja: un módulo de fabricante le gana.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Nada en particular.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- La velocidad solo significa algo si detrás hay una UART.

### Lo que falta
- Nada se compiló ni se probó.
- Control de flujo (la clase no lo define) y corte en el aparato que no lo declara: `NoSoportado`.
- Los módems que además son red (ECM, NCM, MBIM) los llevan sus familias.

## Pruebas
Ninguna propia.
