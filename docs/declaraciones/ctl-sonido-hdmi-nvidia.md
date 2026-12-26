---
id: ctl-sonido-hdmi-nvidia
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/hdmi-nvidia
depende_de: [biblioteca, controlador, codec-hda]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-hdmi-nvidia

Módulo de la familia `sonido` para el audio HDMI/DisplayPort de NVIDIA (códecs
`10de`). Lo que no se nombra aquí (rutas, presencia, volumen, ahorro de los conversores, reanudación) es de [codec-hda](codec-hda.md). Investigación: [I-110](../investigacion/externa/I-110.md).

## Qué hace y qué promete
- Gráficas: el pin solo tiene salida mientras suena. El infoframe de
  DisplayPort de NVIDIA, el multicanal y MST los da el genérico.
- Chipsets MCP: protección de audio, control del pin 0x05 y, sin ELD, PCM
  estéreo de 32 a 48 kHz y 16 bits.

## Se toca libremente
Los textos, los plazos y las tablas; cada dato con su fuente.

## No tocar sin revisar
Ninguna zona protegida propia. El tope de 0 dB es de
[codec-hda](codec-hda.md).

## Dónde tener más cuidado
Sin compilar ni probar en ninguna máquina.

### Lo que falta
- MCP de ocho canales: solo dos (el reparto en cuatro conversores no está).
- Formatos comprimidos o de alta velocidad.

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`. No hay
pruebas propias.
