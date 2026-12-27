---
id: ctl-plataforma-nuvoton
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/nuvoton
depende_de: [controlador, plataforma, comun-superio]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-nuvoton

Super I/O Winbond W83xxx y Nuvoton NCT610x a NCT679x. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
- Temperaturas, tensiones y ventiladores; mando manual de ventiladores y devolución al firmware.
- Vigilante (dispositivo lógico 8).
- Al morir el proceso, el rescate devuelve los ventiladores a como estaban.

## Se toca libremente
Textos y nombres de canales.

## No tocar sin revisar
Las tablas de registros por modelo (`tablas.rs`).

## Dónde tener más cuidado
Cambiar de banco (0x4E) afecta a quien más lea el chip. Los divisores de la familia W83627HF usan los mismos bits que la EHF, sin cotejo aparte.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- Los ventiladores por PWM de la familia W83627HF solo se leen: no hay mandos.
- Curvas automáticas propias del chip, límites y alarmas: no se programan.
- Las tensiones salen sin el divisor de la placa (lo que mide el pin).
