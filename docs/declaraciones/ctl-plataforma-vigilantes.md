---
id: ctl-plataforma-vigilantes
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/vigilantes
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: [E-453]
zonas_protegidas: []
---

# ctl-plataforma-vigilantes

Vigilantes del conjunto de chips; los de Super I/O van en su módulo. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
- Intel 6300ESB; TCO de AMD en sus cuatro formas (SP5100, SB800, EFCH por puertos y por
  memoria); TCO de Intel versiones 1 a 6 (la 4 con NO_REBOOT en la banda lateral y la 5 en el
  controlador de energía INT34D2); y la tabla WDAT del ACPI, que se prefiere.
- Ninguno se arma solo; lo arma [sistema](sistema.md) mientras se mide ([E-453](../errores/E-453.md)); se para al suspender y al soltar.

## Se toca libremente
Textos.

## No tocar sin revisar
El orden de desbloqueo y de recarga de cada uno.

## Dónde tener más cuidado
Un latido mal hecho reinicia el equipo.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- TCO de Intel: la banda lateral de la versión 4 solo se busca en 00:1f.1.
- El firmware también toca el par 0xCD6 desde el AML, sin el cerrojo de los controladores.
