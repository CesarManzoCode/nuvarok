---
id: ctl-plataforma-huella-mafp
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-mafp
depende_de: [lector-huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-mafp

El lector de MicroarrayTech que compara en el chip. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `3274:8012`. Las huellas viven en el lector; identifica cada una un bloque que el servicio puede exportar e importar.

- Registrar (12 tomas), verificar, identificar, listar y borrar.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- La fuente vacía el almacén antes de registrar (`EMPTY`); aquí no se manda, porque borraría las huellas guardadas.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Confirmar con el aparato que registrar sin vaciar antes funciona.
- Probarlo con el aparato.
