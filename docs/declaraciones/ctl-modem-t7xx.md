---
id: ctl-modem-t7xx
tipo: declaracion
capa: pieza
codigo: usuario/controladores/modem/t7xx
depende_de: [controlador, biblioteca, modem]
decisiones: [D-011, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/modem/t7xx/src/chip.rs
    huella: ""
    motivo: "Reinicios de bloques del chip y traducción de direcciones: un valor mal puesto deja al módem escribiendo donde no debe."
  - ruta: usuario/controladores/modem/t7xx/src/dpmaif.rs
    huella: ""
    motivo: "Los parámetros del camino de datos deben coincidir con las medidas de los búferes; si no, el aparato escribe fuera de ellos."
---

# ctl-modem-t7xx

## Qué hace y qué promete
El MediaTek T700 (FM350, `14c3:4d75`): saludo con los dos sistemas del módem, MBIM y AT por
CLDMA y paquetes por DPMAIF. El arranque va por pasos, sin detener a los demás módems;
lee el volcado de una excepción, y si el módem no vuelve se le reinicia por el `_RST`. Suspende y reanuda avisando al módem. Fuentes en
[I-106](../investigacion/externa/I-106.md).

## Se toca libremente
Mensajes y textos.

## No tocar sin revisar
`chip.rs` y las medidas de `dpmaif.rs`.

## Dónde tener más cuidado
El canal, el largo y el búfer de cada aviso PIT vienen del aparato.

## Lo que falta
- Que no se ha compilado ni probado.
- El puerto de diagnóstico y el de firmware.
- Solo se usa la primera cola de subida.

## Pruebas
No tiene.
