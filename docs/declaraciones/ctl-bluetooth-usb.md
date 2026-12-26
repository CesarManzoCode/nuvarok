---
id: ctl-bluetooth-usb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/bluetooth/usb
depende_de: [controlador, bluetooth-transporte]
decisiones: [D-011, D-061]
errores: []
zonas_protegidas: []
---

# ctl-bluetooth-usb

## Qué hace y qué promete

El adaptador USB de la clase de Bluetooth (E0/01/01) que no necesita que se le
suba nada: reinicia, lee la versión y pasa los paquetes.

## Se toca libremente
- Textos.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- Sus reglas son por clase: un chip que necesita firmware debe tener módulo
  propio con reglas por fabricante y producto, o este lo toma sin subírselo.
- El servicio `usb` publica por separado la interfaz de HCI y la de voz, las dos
  con la clase de Bluetooth. El módulo toma la de voz al abrirse y su
  publicación se retira; como el servicio adopta la primera que aparece, la de
  HCI, la de voz no llega a arrancarse sola.

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| Firmware de fabricante | ninguno: el chip responde con lo que traiga, o no contesta y el arranque falla con el motivo |

## Pruebas
Ninguna.
