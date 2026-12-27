---
id: ctl-plataforma-apple-gmux
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/apple-gmux
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-apple-gmux

## Qué hace y qué promete
El gmux de los MacBook Pro con dos gráficas: brillo, gráfica que maneja la pantalla y corriente de la dedicada. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, registros, números de función y bits: son del hardware o del firmware y están cotejados en I-116.

## Dónde tener más cuidado
Cambiar de gráfica con el equipo andando puede dejar la pantalla en negro mientras los controladores de gráficos no lo acompañen. Lo mismo apagar la dedicada si es la que muestra.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-27).

## Lo que falta
- Los gmux en memoria (los más nuevos).
- Leer si la dedicada tiene corriente.
- Coordinar el cambio con la familia de vídeo.
