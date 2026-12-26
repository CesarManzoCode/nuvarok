---
id: ctl-usb-uhci
tipo: declaracion
capa: pieza
codigo: usuario/controladores/usb/uhci
depende_de: [controlador, usb-anfitrion]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-usb-uhci

## Qué hace y qué promete
Anfitriones UHCI 1.1 (PCI 0C0300), por puertos de E/S. Fuentes en I-069.

- Quita la emulación del firmware (`LEGSUP`) y manda las interrupciones a la línea.
- Sin interrupción de cambios de puerto: `sin_interrupciones` es `true` y los puertos se sondean.
- Un TD por paquete; el toggle lo lleva el programa y se renumera tras un paquete corto.
- Recupera ancho de banda mientras haya control o bulk de plena velocidad pendiente.
- El horario termina en un TD inactivo (errata de PIIX).
- Rarezas: VIA y Zhaoxin (sobrecorriente invertida), HP (reinicio de puerto lento), Genesys e Intel
  con sobrecorriente (sin interrupción de reanudar).

## Se toca libremente
Mensajes, tamaños máximos, plazos.

## No tocar sin revisar
`tejer_colas`: el orden de las colas y el lazo de recuperación.

## Dónde tener más cuidado
`renumerar` y `vaciar_cola`: de ellos depende la secuencia de datos.

## Pruebas
Ninguna: sin probar en hardware.

## Lo que falta
- La recuperación de ancho de banda no se apaga aunque el aparato conteste `NAK` sin fin: ocupa el
  bus PCI mientras haya una transferencia pendiente.
- Placa Asus A7V8X (despierta sola con la suspensión global): no se distingue sin DMI.
- El controlador no se suspende solo cuando está ocioso.
