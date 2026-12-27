---
id: ctl-sonido-senarytech
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/senarytech
depende_de: [biblioteca, controlador, codec-hda]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-senarytech

Módulo de la familia `sonido` para los códecs Senarytech (`1fa8`). Lo que no se nombra aquí (rutas, presencia, volumen, ahorro de los conversores, reanudación) es de [codec-hda](codec-hda.md). Investigación: [I-110](../investigacion/externa/I-110.md).

## Qué hace y qué promete
Genérico con EAPD encendido.

## Se toca libremente
Los textos, los plazos y las tablas; cada dato con su fuente.

## No tocar sin revisar
Ninguna zona protegida propia. El tope de 0 dB es de
[codec-hda](codec-hda.md).

## Dónde tener más cuidado
Sin compilar ni probar en ninguna máquina.

### Lo que falta
- El reconocimiento propio de diadema que pudiera tener (la fuente no trae
  ninguno para estos).

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`. No hay
pruebas propias.
