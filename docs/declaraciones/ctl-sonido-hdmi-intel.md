---
id: ctl-sonido-hdmi-intel
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/hdmi-intel
depende_de: [biblioteca, controlador, codec-hda]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-hdmi-intel

Módulo de la familia `sonido` para el audio HDMI/DisplayPort de las gráficas
de Intel (códecs `8086`). Lo que no se nombra aquí (rutas, presencia, volumen, ahorro de los conversores, reanudación) es de [codec-hda](codec-hda.md). Investigación: [I-110](../investigacion/externa/I-110.md).

## Qué hace y qué promete
- Antes de recorrer el códec y antes de reanudarlo, enciende por el nodo de
  fabricante (0x08 de Haswell a Kaby Lake, 0x0b en Gemini y Cannon Lake, 0x02
  desde Ice Lake) todos los pines y conversores y el modo DisplayPort 1.2.
- Multicanal, ELD, infoframe y varios monitores por puerto (MST) los da el
  genérico.

## Se toca libremente
Los textos, los plazos y las tablas; cada dato con su fuente.

## No tocar sin revisar
Ninguna zona protegida propia. El tope de 0 dB es de
[codec-hda](codec-hda.md).

## Dónde tener más cuidado
Sin compilar ni probar en ninguna máquina.

### Lo que falta
- El ELD que manda la gráfica por la puerta de [sonido](sonido.md) solo
  sirve de aviso: el que se usa es el del propio códec. La corriente la pide el
  servicio, no este módulo (2026-12-28, sin compilar ni probar,
  [I-134](../investigacion/externa/I-134.md)).
- El flujo mudo que mantiene despierto el enlace.
- Formatos comprimidos o de alta velocidad (no hay tipo de formato comprimido) y
  más de 48 kHz cuando piden otro multiplicador en la gráfica.

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`. No hay
pruebas propias.
