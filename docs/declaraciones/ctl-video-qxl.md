---
id: ctl-video-qxl
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/qxl
depende_de: [biblioteca, controlador, video-marco, comun-buses]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-qxl

Módulo de la familia `video`; lo común está en [video-marco](video-marco.md).
Investigación: [I-086](../investigacion/externa/I-086.md).

## Qué hace y qué promete
QXL (1b36:0100, revisión 3 en adelante) en modo nativo: superficie primaria y órdenes de
dibujo (`QXL_DRAW_COPY`) para lo que cambia. Restaurar reinicia y vuelve a VGA.

## Dónde tener más cuidado
Las direcciones QXL llevan ranura y generación; la zona de cada imagen lleva su cabecera delante.

### Lo que falta
- Una sola pantalla y sin puntero; sin superficies aparte ni 3D.
- El modo de arranque (VGA) no se puede leer: no se informa como encendido.
- Revisiones anteriores a 3: error claro.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
