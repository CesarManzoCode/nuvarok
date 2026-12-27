---
id: ctl-sonido-via
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/via
depende_de: [biblioteca, controlador, codec-hda]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-via

Módulo de la familia `sonido` para los códecs VIA (`1106`). Lo que no se nombra aquí (rutas, presencia, volumen, ahorro de los conversores, reanudación) es de [codec-hda](codec-hda.md). Investigación: [I-110](../investigacion/externa/I-110.md).

## Qué hace y qué promete
Genérico con EAPD y los arreglos de equipo de VT2002P y parientes.

## Se toca libremente
Los textos, los plazos y las tablas (modelos); cada dato con su fuente.

## No tocar sin revisar
Ninguna zona protegida propia. El tope de 0 dB es de
[codec-hda](codec-hda.md).

## Dónde tener más cuidado
Sin compilar ni probar en ninguna máquina.
Las tablas `modelos.rs` salen de un programa: no se editan a mano.

### Lo que falta
- Las correcciones propias de VIA que no son pines (modos de energía de los
  nodos, mezcla de monitoreo).

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`. No hay
pruebas propias.
