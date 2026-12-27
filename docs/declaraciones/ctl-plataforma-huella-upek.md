---
id: ctl-plataforma-huella-upek
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-upek
depende_de: [lector-huella, huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-upek

Los lectores de UPEK. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `0483:2016` (TouchStrip), `0483:2015` y `2017`, `147e:3001` (TouchChip), `147e:2016` y `2020` (coprocesador o sensor de deslizar, según la versión), `147e:1000` y `1001` (deslizar).

- TouchStrip: compara en el chip, pero la plantilla la guarda el equipo y se le manda en cada verificación; identificar pide una pasada por candidata.
- Los demás dan la imagen y compara el equipo.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El umbral de coincidencia no está medido con este sensor (ver [huella](huella.md)).
- El `147e:2016` es dos aparatos distintos: la versión USB decide.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Probarlo con el aparato.
