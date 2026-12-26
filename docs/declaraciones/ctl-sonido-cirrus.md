---
id: ctl-sonido-cirrus
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/cirrus
depende_de: [biblioteca, controlador, codec-hda]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-cirrus

Módulo de la familia `sonido` para los códecs Cirrus Logic (`1013`). Lo que no se nombra aquí (rutas, presencia, volumen, ahorro de los conversores, reanudación) es de [codec-hda](codec-hda.md). Investigación: [I-110](../investigacion/externa/I-110.md).
Los amplificadores sueltos CS35L son de [ctl-sonido-cs35l](ctl-sonido-cs35l.md).

## Qué hace y qué promete
- CS4206/7: coeficientes de arranque, errata de las revisiones C0 a C2, S/PDIF y
  micrófonos digitales. CS4208 (incluidos los Mac) y CS4210/3: sus coeficientes;
  en los que tienen un amplificador para audífonos y otro para altavoces en
  líneas GPIO distintas, enciende el que toca.
- CS8409 con uno o dos CS42L42 (equipos Dell de la tabla): arranca el puente y
  los acompañantes por el I²C del puente, reconoce la clavija (CTIA, OMTP, sin
  micrófono), volumen de salida y captura en el acompañante, calla los altavoces
  con audífonos, 48 kHz, y los pone en reposo al dormir.
- Los demás Cirrus: genérico con EAPD.

## Se toca libremente
Los textos, los plazos y las tablas (secuencias, modelos); cada dato con su fuente.

## No tocar sin revisar
Ninguna zona protegida propia. El tope de 0 dB es de
[codec-hda](codec-hda.md).

## Dónde tener más cuidado
Sin compilar ni probar en ninguna máquina.
`datos8409.rs` y `modelos.rs` salen de un programa: no se editan a mano.

### Lo que falta
- CS8409 en equipos que no están en la tabla: no se toca (queda como genérico, sin
  sonido analógico, porque sin su tabla no se sabe cómo está cableado).
- CS8409: la recuperación si el PLL del acompañante se pierde, más allá de dar el
  error.
- CS4208 de MacMini: la detección invertida del conector y el conmutador S/PDIF.
- CS4210/3: el silencio del conector S/PDIF al sacarlo.

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`. No hay
pruebas propias.
