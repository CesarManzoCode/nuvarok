---
id: ctl-impresion-ipp-usb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/impresion/ipp-usb
depende_de: [controlador, biblioteca, impresion-usb]
decisiones: [D-011, D-017, D-021, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-impresion-ipp-usb

## Qué hace y qué promete
Las interfaces de protocolo 4 (IPP sobre USB): cada una es un canal HTTP por el
que [`impresion`](impresion.md) habla IPP y eSCL. Todo lo hace
[`impresion-usb`](impresion-usb.md).

## Se toca libremente
Nada propio.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
Un aparato trae varias interfaces así: el servicio junta sus canales.

## Lo que falta
Lo de `impresion-usb`.

## Pruebas
Ninguna: sin probar en una máquina real.
