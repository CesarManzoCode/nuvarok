---
id: lector-huella
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/lector-huella
depende_de: [controlador, biblioteca, huella]
decisiones: [D-011, D-017, D-029, D-031, D-035]
errores: []
zonas_protegidas: []
---

# lector-huella

Lo común de los módulos de lector de huella: el enlace USB o SPI, el trait de cada lector y el
controlador de la familia [plataforma](plataforma.md) que lo envuelve.

## Qué hace y qué promete
- `Sensor`: preparar, listar, inscribir, identificar, borrar y reposar. `SensorImagen` con
  `EnEquipo`: el que solo da la imagen se compara con [huella](huella.md) (8 tomas al inscribir,
  3 pruebas al identificar).
- `Donde` dice dónde se comparan: en el chip, en un chip que no sabe listar, o en el equipo.
- Las operaciones que esperan el dedo avanzan con los avisos del bus sin detener al servicio,
  se cancelan y contestan por sucesos; mientras hay una, las demás órdenes contestan `Lleno`.
- El número de una huella sale de sus datos: no cambia entre arranques.
- `Exportar` da `[1, clase, largo, nombre, datos]`; `Importar` la vuelve a dar a conocer. En
  los de chip con lista falla si el lector ya no la tiene; en los demás la retiene en memoria.
  Guardarla es de quien la exporta ([usuarios](usuarios.md)).
- Ahorro: tras 5 s sin usarlo suspende el puerto USB y lo reanuda antes de la siguiente orden.
  No al `0483:2016`, que la fuente no deja suspender; por SPI no hay puerto que suspender.
- Suspender cancela la lectura y suspende el puerto; reanudar vuelve a preparar el lector.
  Retirado el aparato, contesta ausente.

## Se toca libremente
Plazos, cantidad de tomas y textos.

## No tocar sin revisar
La forma exportada: hay huellas guardadas con ella.

## Dónde tener más cuidado
- Una operación que no se deja cancelar en dos segundos deja el controlador sin sensor.
- Las órdenes cortas se hacen en el momento: un lector lento detiene al hilo de la familia.

## Pruebas
Ninguna: nada se compiló ni se probó.

## Lo que falta
Probarlo con un aparato.
