---
id: impresion-usb
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/impresion-usb
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-017, D-035]
errores: [E-314]
zonas_protegidas: []
---

# impresion-usb

## Qué hace y qué promete
`CanalUsb`, el `ControladorImpresion` de la clase USB 7: elige la alternativa de
la interfaz según los protocolos preferidos, envía sin bloquear con hasta cuatro
transferencias en cola (una impresora puede tardar minutos en aceptar más), deja
una lectura en vuelo, lee la identificación IEEE 1284 y el estado del puerto,
reinicia, suspende, reanuda y suelta el aparato si se retira. Lo usan
`ctl-impresion-usb` y `ctl-impresion-ipp-usb`. Fuentes en
[I-108](../investigacion/externa/I-108.md).

## Se toca libremente
Tamaños y cantidad de transferencias.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
`SOFT_RESET` se pide como de clase a la interfaz y, si el aparato la rechaza,
como la piden las impresoras hechas según la versión 1.0 (a «otro»).

## Lo que falta
- IEEE 1284.4 (protocolo 3): una interfaz que solo ofrezca eso no se abre y el
  módulo dice que no encuentra una alternativa que sepa hablar.

## Pruebas
Ninguna: sin probar en una máquina real.
