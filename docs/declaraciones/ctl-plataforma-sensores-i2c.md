---
id: ctl-plataforma-sensores-i2c
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/sensores-i2c
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-sensores-i2c

Sensores de temperatura y PMBus por I²C o SMBus. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
- LM75 y compatibles, JC-42.4, SPD5118, ADT7410/7420/7422: temperatura.
- PMBus básico: tensiones, corrientes, temperaturas, ventiladores y potencias que el aparato declare.
- Solo escribe el modo de conversión de LM75 y ADT74x0, y lo devuelve.

## Se toca libremente
Textos y reglas.

## No tocar sin revisar
Que no se escriba nada más: en SMBus hay memorias que se dañan.

## Dónde tener más cuidado
La página de la memoria SPD5118 la comparte con el firmware.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- El sensor JC-42.4 solo se busca junto a memorias DDR3 y DDR4.
- Alarmas, límites y páginas múltiples de PMBus.
