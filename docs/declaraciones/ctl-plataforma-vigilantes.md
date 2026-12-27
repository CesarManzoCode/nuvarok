---
id: ctl-plataforma-vigilantes
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/vigilantes
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-vigilantes

Vigilantes del conjunto de chips; los de Super I/O van en su módulo. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
- Intel 6300ESB; TCO de AMD en sus cuatro formas (SP5100, SB800, EFCH por puertos y por
  memoria); TCO de Intel versiones 1, 2, 3 y 6; y la tabla WDAT del ACPI, que se prefiere.
- Ninguno se arma solo; se para al suspender y al soltar.

## Se toca libremente
Textos.

## No tocar sin revisar
El orden de desbloqueo y de recarga de cada uno.

## Dónde tener más cuidado
Un latido mal hecho reinicia el equipo.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- TCO de Intel versiones 4 y 5.
- En los AMD por puertos, el par 0xCD6 lo usa también el controlador del SMBus sin cerrojo común.
