---
id: ctl-video-matrox-g200
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/matrox-g200
depende_de: [biblioteca, controlador, video-marco, pantalla]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-matrox-g200

Módulo de la familia `video`; lo común está en [video-marco](video-marco.md).
Investigación: [I-086](../investigacion/externa/I-086.md).

## Qué hace y qué promete
G200 de servidores (0522, 0524, 0530, 0532, 0533, 0534, 0536, 0538): PLL de cada variante,
CRTC a 32 bits, EDID por DDC, gama. Sin monitor da los modos de siempre para la consola remota.
No escribe nada hasta el primer modo.

## Dónde tener más cuidado
Cada variante escribe su PLL en otro orden y con otros registros: un error ahí deja sin señal.

### Lo que falta
- G200 de escritorio (0520, 0521): error claro (sus relojes salen del BIOS).
- Sin puntero, sin avisar a la consola remota del cambio de modo (parada y arranque de su
  lectura), sin cambio en caliente del monitor.
- Restaurar repone los registros VGA, no la PLL del firmware.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
