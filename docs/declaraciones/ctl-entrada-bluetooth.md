---
id: ctl-entrada-bluetooth
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/bluetooth
depende_de: [controlador, hid, puente-bluetooth, bluetooth]
decisiones: [D-011, D-021, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-bluetooth

## Qué hace y qué promete

Teclados, ratones, mandos y demás aparatos HID por Bluetooth, clásicos o LE.
[bluetooth](bluetooth.md) habla con el aparato (HIDP o GATT) y lo publica con el
bus `bluetooth-hid`; el módulo recibe el descriptor de informes y le pone el
controlador HID común (`controladores-comun/hid`), que entiende cualquiera por
su descriptor. Lo que se pide (informes, luces, vibración, dormir) viaja por el
canal de [puente-bluetooth](puente-bluetooth.md).

Si el canal se cierra (el aparato se desconectó), el controlador se da por
ausente y la interfaz se retira.

## Se toca libremente
- Plazos y textos.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- El primer mensaje del servicio es siempre el descriptor: si cambia el orden,
  el módulo no arranca.

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| Probar con aparatos reales | — |
| Cambiar la frecuencia o la resolución | `NoSoportado` (lo da el controlador HID común) |

## Pruebas
Ninguna.
