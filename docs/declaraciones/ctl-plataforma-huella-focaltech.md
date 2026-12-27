---
id: ctl-plataforma-huella-focaltech
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-focaltech
depende_de: [lector-huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-focaltech

Los lectores de FocalTech que comparan en el chip. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `2808:*` de la lista de reglas. Las huellas viven en el lector; identifica cada una un bloque que el servicio puede exportar e importar.

- Registrar, verificar, identificar, listar y borrar.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El `2808:6553` no admite dos huellas con el mismo nombre de usuario; la regla lo marca.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Probarlo con el aparato.
