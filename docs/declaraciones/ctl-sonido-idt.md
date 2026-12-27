---
id: ctl-sonido-idt
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/idt
depende_de: [biblioteca, controlador, codec-hda]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-idt

Módulo de la familia `sonido` para los códecs IDT y Sigmatel (`111d`, `8384`). Lo que no se nombra aquí (rutas, presencia, volumen, ahorro de los conversores, reanudación) es de [codec-hda](codec-hda.md). Investigación: [I-110](../investigacion/externa/I-110.md).

## Qué hace y qué promete
EAPD, arreglos del equipo por subsistema y, en las familias que llevan el
amplificador en GPIO 0 (92HD71Bxx, 92HD73xx, STAC927x, STAC9205), esa línea
encendida cuando el equipo no dice otra cosa.

## Se toca libremente
Los textos, los plazos y las tablas (modelos); cada dato con su fuente.

## No tocar sin revisar
Ninguna zona protegida propia. El tope de 0 dB es de
[codec-hda](codec-hda.md).

## Dónde tener más cuidado
Sin compilar ni probar en ninguna máquina.
Las tablas `modelos.rs` salen de un programa: no se editan a mano.

### Lo que falta
- LED de micrófono y de audífonos de HP que van por línea GPIO propia.
- Las correcciones de HP 71Bxx que no son datos y la perilla de volumen.

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`. No hay
pruebas propias.
