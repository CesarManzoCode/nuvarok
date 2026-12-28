---
id: ctl-plataforma-huella-goodix
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-goodix
depende_de: [lector-huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-goodix

Los lectores de Goodix que comparan en el chip. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `27c6:*` de la lista de reglas. Las huellas viven en el lector; identifica cada una un bloque que el servicio puede exportar e importar.

- Registrar (8 a 17 tomas según el modelo), verificar, identificar, listar, borrar una y todas.
- Comprueba el CRC de cada respuesta.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- Si el almacén del lector está dañado se informa; no se borra solo.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Actualizar el firmware del lector: el que no está en el firmware de aplicación contesta `NoSoportado` con el nombre del que tiene.
- Probarlo con el aparato.
