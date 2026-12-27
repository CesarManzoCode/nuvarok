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
la alternativa de IPP sobre USB, luego la bidireccional, luego la de solo ida y,
si no hay otra, IEEE 1284.4 (protocolo 3).
Todo lo hace [`impresion-usb`](impresion-usb.md).

## Se toca libremente
El orden de preferencia.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
El protocolo 3 va al final: la interfaz que lo trae junto a otro se abre con el
otro, que no necesita paquetes ni créditos.

## Lo que falta
Lo de `impresion-usb`.

## Pruebas
Ninguna: sin probar en una máquina real.
