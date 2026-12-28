---
id: ctl-plataforma-huella-egis
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-egis
depende_de: [lector-huella, huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-egis

Los lectores de Egis (LighTuning). Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `1c7a:*` de la lista de reglas.

- Comparan en el chip (`0582` a `0588`, `05a1`, y el ETU905 `05ae` y `9201`): registrar, verificar, identificar, listar y borrar.
- De deslizar (`0570`, `0571`) y ES603 (`0603`): imagen que compara el equipo. El ES603 se calibra al arrancar.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El umbral de coincidencia no está medido con este sensor (ver [huella](huella.md)).
- El ETU905 quiere que una identificación cortada se cierre: lo hace el reposo.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Probarlo con el aparato.
