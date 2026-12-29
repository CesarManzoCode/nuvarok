---
id: ctl-plataforma-ite
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/ite
depende_de: [controlador, plataforma, comun-superio]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: [E-436]
zonas_protegidas: []
---

# ctl-plataforma-ite

Super I/O ITE IT8705F a IT8696E. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
- Temperaturas, tensiones y ventiladores; mando de ventiladores y devolución.
- Vigilante (dispositivo lógico 7).
- IT8655E (la placa de César): no ofrece los ventiladores cuyas patas la placa usa para otra cosa, y
  en cada acceso pone el banco 0 y calla el SMBus del chip, y los deja como estaban.

## Se toca libremente
Textos y nombres de canales.

## No tocar sin revisar
La tabla de modelos y sus rasgos.

## Dónde tener más cuidado
El IT8696E se tomó del controlador mantenido fuera del árbol de Linux.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- Curvas automáticas, límites y alarmas: no se programan.
- El banco y el SMBus solo se cuidan en el IT8655E; el IT8622E, el IT8628E, el IT8686E, el IT8689E y
  el IT8696E también tienen SMBus propio.
- Las tensiones salen sin el divisor de la placa.
