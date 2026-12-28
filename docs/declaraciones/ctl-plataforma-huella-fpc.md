---
id: ctl-plataforma-huella-fpc
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-fpc
depende_de: [lector-huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-fpc

Los lectores de FPC que comparan en el chip. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `10a5:*` de la lista de reglas. Las huellas viven en el lector; identifica cada una un bloque que el servicio puede exportar e importar.

- Registrar, verificar, identificar, listar y borrar.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El estado de energía del equipo no se le avisa al lector (`INDICATE_S_STATE` no se usa).

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Avisar al lector del estado de energía.
- Probarlo con el aparato.
