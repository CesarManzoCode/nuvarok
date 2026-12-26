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
- Intel 6300ESB, TCO de los AMD (forma por memoria de los Zen) y TCO de Intel versión 6.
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
- Ningún servicio publica `sp5100-tco` ni `itco-v6` todavía.
- TCO de Intel anteriores a la versión 6 y los AMD anteriores a la forma por memoria.
- La tabla WDAT del ACPI.
