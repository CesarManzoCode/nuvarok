---
id: ctl-video-aspeed
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/aspeed
depende_de: [biblioteca, controlador, video-marco, comun-buses, pantalla]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-aspeed

Módulo de la familia `video`; lo común está en [video-marco](video-marco.md).
Investigación: [I-086](../investigacion/externa/I-086.md).

## Qué hace y qué promete
AST2000 a AST2600 (1a03:2000 y 2010): modos de su tabla a 60 Hz, 32 bits, puntero ARGB4444,
gama, EDID por DDC en VGA. La salida es la VGA que mira la consola remota.

## Dónde tener más cuidado
Los números de modo (CR8C a CR97) son lo que lee el controlador de gestión.

### Lo que falta
- Arranque en frío (sin firmware que la inicie): error claro.
- DisplayPort (DP501 y ASTDP) y SIL164: no se programan.
- Solo 60 Hz. En la 2.ª y 3.ª generación, sin distinguirlas, no hay 1920 de ancho.
- El tipo exacto de chip (puente P2A) y la configuración de memoria no se leen.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
