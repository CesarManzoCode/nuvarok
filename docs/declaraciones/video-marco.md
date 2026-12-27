---
id: video-marco
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/video-marco
depende_de: [biblioteca, controlador, pantalla]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# video-marco

Lo común a las gráficas sin aceleración: el trait de la familia [video](video.md) escrito una vez.
Investigación: [I-086](../investigacion/externa/I-086.md).

## Qué hace y qué promete
Cada módulo pone un `Chip` (conectores, EDID o modos, encender, mostrar, puntero, gama,
restaurar) y `Marco` pone búferes, cambios con vuelta atrás, repaso periódico y suspensión.
`Sombra` manda solo lo que cambió a quien no lee la imagen solo. `i2c` es I²C a mano para el
EDID; `dispi` los registros VBE de Bochs; `puertos` los puertos fijos de una VGA.

## Dónde tener más cuidado
Los búferes de sistema los puede estar escribiendo el cliente mientras se copian: se leen una vez.

### Lo que falta
- Sin aceleración, sin varios planos ni rotación: se contesta que no se soporta.
- Sin blanqueo real: `vsync` espera un periodo de 60 Hz.
- El servicio `video` no entrega el recurso «puertos»: `puertos::fijos` contesta que hace falta.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
