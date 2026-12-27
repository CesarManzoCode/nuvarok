---
id: ctl-periferico-pl2303
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/pl2303
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-periferico-pl2303

## Qué hace y qué promete

Prolific PL2303 en todas sus versiones (H, HX, TA, TB, HXD, GC, GB, GT, GL, GE, GS, GR,
GQ) y PL2533, PL2543, PL2565. El tipo sale del descriptor y, en dos casos, de si contesta un
registro. Velocidad directa o como mantisa y exponente.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Lista de identificadores.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- La serie G numera distinto sus pedidos de registro.

### Lo que falta
- Nada se compiló ni se probó.
- Control de flujo DTR/DSR, XON/XOFF en el PL2303H y el corte en un clon de HXD: `NoSoportado`.
- Los GPIO.

## Pruebas
Ninguna propia.
