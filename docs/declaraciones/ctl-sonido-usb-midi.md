---
id: ctl-sonido-usb-midi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/usb-midi
depende_de: [biblioteca, controlador, usb-midi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-usb-midi

Módulo de la familia `sonido` para los aparatos MIDI por USB (clase 0x01,
subclase 0x03): teclados, controladores, interfaces. Lo usa
[sonido](sonido.md). El protocolo es de [usb-midi](usb-midi.md).

## Qué hace y qué promete
Es una tarjeta sin audio: solo puertos MIDI. Avisa lo que llega, suspende y
reanuda, ahorra energía sin puertos abiertos y avisa que se desenchufó. Un
aparato sin ningún puerto que sirva es un fallo con su causa.

## Se toca libremente
Los textos.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
La suspensión del puerto falla si el servicio USB usa otra función del mismo
aparato; entonces duerme con el equipo.

### Lo que falta
- Probarlo con aparatos reales; lo de [usb-midi](usb-midi.md).

## Pruebas
Ninguna.
