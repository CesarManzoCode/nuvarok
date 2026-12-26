---
id: ctl-plataforma-sensores-cpu
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/sensores-cpu
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-sensores-cpu

Temperatura del procesador AMD. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
- Zen: Tctl, Tdie y Tccd por el SMN; en la familia 17h, además, la telemetría SVI.
- Familias 10h a 16h: la temperatura de la función 3 del puente norte.
- Solo lee.

## Se toca libremente
Textos.

## No tocar sin revisar
La tabla de desplazamientos por modelo.

## Dónde tener más cuidado
El par índice/dato del SMN lo usa también el firmware.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- Intel: su temperatura está en un MSR y el sistema no deja leer MSR a un módulo (hace falta una llamada de la base).
- Familia 15h modelos 60h a 7Fh: contesta «no soportado».
- Potencia y energía (RAPL), que también son MSR.
