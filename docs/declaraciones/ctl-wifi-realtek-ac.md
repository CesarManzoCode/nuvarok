---
id: ctl-wifi-realtek-ac
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/realtek-ac
depende_de: [biblioteca, controlador, realtek-wifi]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-wifi-realtek-ac

Módulo de la familia `wifi` para los Realtek 802.11ac; lo común está en
[realtek-wifi](realtek-wifi.md). Investigación: [I-094](../investigacion/externa/I-094.md).

## Qué hace y qué promete
RTL8822B, RTL8822C y RTL8821C, por PCIe, USB y SDIO: encendido, firmware (`rtw88/`),
memoria de fábrica, tablas de banda base y radio, canales y anchos, límites de potencia,
envío por colas con agregación y tasas elegidas por el firmware, recepción, claves en el
chip, estación y punto de acceso, monitor, ahorro LPS, reparto fijo de antena con
Bluetooth, reinicio ante un firmware colgado, suspender, reanudar y desconexión.

RTL8723D, RTL8703B, RTL8812A, RTL8821A y RTL8814A se reconocen y contestan que no se
pueden manejar.

## Dónde tener más cuidado
El orden del encendido y de la carga del firmware, y las tablas por condición: con una
placa mal leída se cargan ganancias de otra.

### Lo que falta
- La radio de RTL8723D, RTL8703B, RTL8812A, RTL8821A y RTL8814A: no dan interfaz.
- Calibraciones DPK y GAPK; no se guarda el resultado de la calibración de continua del
  8822C para no repetirla.
- Ajustes dinámicos según la señal (ganancia inicial, umbral de CCK, máscara de tasas).
- Formación de haces.
- Convivencia dinámica con Bluetooth: solo el reparto fijo.
- Fijar la potencia a mano, escaneo por el chip, apagado IPS automático e interruptor de
  radio.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
