---
id: ctl-plataforma-huella-synaptics
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-synaptics
depende_de: [lector-huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-synaptics

Los lectores de Synaptics («Prometheus») que comparan en el chip. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `06cb:*` de la lista de reglas. Las huellas viven en el lector; identifica cada una un bloque que el servicio puede exportar e importar.

- Registrar, verificar, identificar y borrar.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El lector no tiene orden para listar (`Donde::ChipSinLista`): solo se conocen las huellas registradas o importadas mientras corre el controlador.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Listar lo que guarda el chip.
- Probarlo con el aparato.
