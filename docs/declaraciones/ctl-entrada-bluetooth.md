---
id: ctl-entrada-bluetooth
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/bluetooth
depende_de: [controlador, hid, bluetooth]
decisiones: [D-011, D-021, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-bluetooth

## Qué hace y qué promete

Teclados, ratones, mandos y demás aparatos HID por Bluetooth, clásicos o LE.
[bluetooth](bluetooth.md) habla con el aparato (HIDP o GATT) y lo publica; el
módulo pide la presentación (identidad y descriptor de informes) y le pone el
controlador HID común (`controladores-comun/hid`), que entiende cualquiera por
su descriptor. Lo que se pide (informes, luces, vibración) viaja por el canal
con el protocolo de `hid::bluetooth`.

Si el canal se cierra (el aparato se desconectó), el controlador se da por
ausente y la interfaz se retira.

## Se toca libremente
- Plazos y textos.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- Los mensajes van sin número de petición: el servicio publica el aparato «en
  crudo» (`Puentes::publicar_crudo`).

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| Probar con aparatos reales | — |
| Cambiar la frecuencia o la resolución | `NoSoportado` (lo da el controlador HID común) |

## Pruebas
Ninguna.
