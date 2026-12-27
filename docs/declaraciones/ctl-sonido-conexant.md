---
id: ctl-sonido-conexant
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/conexant
depende_de: [biblioteca, controlador, codec-hda]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-conexant

Módulo de la familia `sonido` para los códecs Conexant y Synaptics (`14f1`). Lo que no se nombra aquí (rutas, presencia, volumen, ahorro de los conversores, reanudación) es de [codec-hda](codec-hda.md). Investigación: [I-110](../investigacion/externa/I-110.md).

## Qué hace y qué promete
- EAPD encendido y apagado al dormir; arreglos del equipo por subsistema.
- CX11880 y SN6140 (`14f1:1f86` y `1f87`): ajusta el comparador del micrófono y,
  al enchufar en el pin 0x19, lee del nodo 0x1c qué es (CTIA, OMTP o audífonos) y
  da tensión al micrófono solo si lo hay.

## Se toca libremente
Los textos, los plazos y las tablas (modelos); cada dato con su fuente.

## No tocar sin revisar
Ninguna zona protegida propia. El tope de 0 dB es de
[codec-hda](codec-hda.md).

## Dónde tener más cuidado
Sin compilar ni probar en ninguna máquina.
Las tablas `modelos.rs` salen de un programa: no se editan a mano.

### Lo que falta
- Micrófono digital estéreo invertido, mezcla de captura, LED por EAPD y lo que
  maneja el firmware de ThinkPad.
- CX11880/SN6140: la corrección del micrófono tras suspender de algunos equipos.

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`. No hay
pruebas propias.
