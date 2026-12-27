---
id: ctl-impresion-usb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/impresion/usb
depende_de: [controlador, biblioteca, impresion-usb]
decisiones: [D-011, D-017, D-021, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-impresion-usb

## Qué hace y qué promete
Impresoras USB (interfaz de clase 7, subclase 1, protocolos 1, 2 y 3). Prefiere
la alternativa de IPP sobre USB, luego la bidireccional y luego la de solo ida.
Todo lo hace [`impresion-usb`](impresion-usb.md).

## Se toca libremente
El orden de preferencia.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
Las reglas incluyen el protocolo 3 para que la interfaz que lo trae junto a otro
se abra con el otro.

## Lo que falta
Lo de `impresion-usb`.

## Pruebas
Ninguna: sin probar en una máquina real.
