---
id: ctl-sonido-cs35l
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/cs35l
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-cs35l

Módulo de la familia `sonido` para los amplificadores de altavoces Cirrus Logic
por I²C (`CSC3551`, `CLSA0100`, `CLSA0101`, `CSC3541`, `CLSA3541`: CS35L41;
`CSC3554`, `CSC3556`, `CSC3557`: CS35L54/56/57). Es un códec suelto
(`es_amplificador`): [ctl-sonido-hda](ctl-sonido-hda.md) lo une al códec
analógico o [ctl-sonido-intel-dsp](ctl-sonido-intel-dsp.md) a su I²S, y
[sonido](sonido.md) lo enciende mientras suena un altavoz. Investigación:
[I-110](../investigacion/externa/I-110.md).

## Qué hace y qué promete
- Cableado (canal, refuerzo, línea de reinicio) del `_DSD`; el CS35L41 de los
  equipos que no lo describen, por `_SUB` en la tabla de `datos.rs`.
- CS35L41: reinicio, identidad, correcciones por revisión, recortes de fábrica,
  refuerzo interno o externo, I²S a 48 kHz con ganancia fija, silencio,
  encendido y apagado, averías retenidas anotadas y soltadas, reposo seguro y
  reinicio al despertar.
- CS35L54/56/57 con el programa que traen grabado: reinicio, enlace, sonar y
  pausar por órdenes al programa, silencio propio y reinicio al despertar.
- CS35L41 colgado del DSP (`CSC3541`, `CLSA3541`): refuerzo, pines y alta
  impedancia del `_DSD` de cada aparato, posición por `_UID`, y reloj, formato
  (I²S o DSP A), ranuras y frecuencia del enlace que arma la tarjeta
  ([I-111](../investigacion/externa/I-111.md)).
- La línea de reinicio compartida solo se sube, nunca se baja.

## Se toca libremente
Los textos, los plazos y las tablas (datos); cada dato con su fuente.

## No tocar sin revisar
Ninguna zona protegida propia. El tope de 0 dB es de
[codec-hda](codec-hda.md).

## Dónde tener más cuidado
Sin compilar ni probar en ninguna máquina.
`datos.rs` sale de un programa: no se edita a mano.
- Es potencia sobre altavoces reales: los datos del refuerzo (bobina, corriente,
  condensador) tienen que ser los del equipo; con uno desconocido no se enciende.

### Lo que falta
- El programa del DSP del CS35L41 y las correcciones y ajustes del CS35L5x
  (protección y afinado del altavoz), y la calibración del equipo: suena con
  ganancia fija.
- Amplificadores por SPI: `AparatoSpi` no dice qué selección de chip es, así que
  no se sabe cuál es cada uno.
- CS35L63, y CS35L54/56/57 sin `_DSD`.
- Refuerzo compartido entre amplificadores.
- Interrupciones: las averías del CS35L41 se miran al parar; las del CS35L5x no.

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`. No hay
pruebas propias.
