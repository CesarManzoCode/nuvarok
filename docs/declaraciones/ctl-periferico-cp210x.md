---
id: ctl-periferico-cp210x
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/cp210x
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-periferico-cp210x

## Qué hace y qué promete

Puentes Silicon Labs CP2101, CP2102, CP2102N, CP2103, CP2104, CP2105 (dos canales) y CP2108
(cuatro). El tipo se le pregunta al chip. Modo serie, control de flujo, corte, pines GPIO
donde el chip los tiene. Los errores de línea llegan en el modo de eventos (escape 0xEC);
los clones que no lo admiten quedan sin ellos.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Lista de identificadores.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- El byte de escape se quita de los datos: partido entre dos paquetes también.

### Lo que falta
- Nada se compiló ni se probó.
- Grabar su memoria de configuración.

## Pruebas
Ninguna propia.
