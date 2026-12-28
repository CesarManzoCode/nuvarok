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
reinicia, suspende, reanuda y suelta el aparato si se retira. Con el protocolo 3
(IEEE 1284.4, `dot4.rs`) abre el canal de imprimir, manda los datos en paquetes
según el crédito que le den y concede crédito para lo que contesta. Lo usan
`ctl-impresion-usb` y `ctl-impresion-ipp-usb`. Fuentes en
[I-108](../investigacion/externa/I-108.md).

## Se toca libremente
Tamaños y cantidad de transferencias.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- En 1284.4 solo puede haber una orden propia sin respuesta, y sin crédito no
  se manda un solo paquete de datos: el crédito se pide, no se supone.
- Abrir el canal espera (hasta 8 s) dentro de `abrir`, al reiniciar y al
  reanudar.
`SOFT_RESET` se pide como de clase a la interfaz y, si el aparato la rechaza,
como la piden las impresoras hechas según la versión 1.0 (a «otro»).

## Lo que falta
- 1284.4: solo el canal de imprimir (no el de estado PML ni el de escanear), sin
  `Exit` al soltar, y sin las variantes propias de HP que entran en 1284.4
  desde una interfaz bidireccional.

## Pruebas
Ninguna: sin probar en una máquina real (1284.4 escrito sin compilar, 2026-12-27).
