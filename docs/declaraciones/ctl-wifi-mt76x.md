---
id: ctl-wifi-mt76x
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/mt76x
depende_de: [mediatek-wifi, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-380]
zonas_protegidas: []
---

# ctl-wifi-mt76x

## Qué hace y qué promete
MediaTek MT7612, MT7632, MT7662 y MT7602, por PCIe y USB. Firmware, eFuse y
calibraciones, 2,4 y 5 GHz hasta 80 MHz, estación, punto de acceso y monitor,
claves WEP, TKIP y CCMP en el chip, agregación, búsqueda, región, reinicio,
suspender y reanudar, desconexión.

## Se toca libremente
Identificadores, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
`phy.rs`: valores y orden de la radio y sus calibraciones.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- MT7610, MT7630, MT7650 y MT7603: los tres primeros se reconocen y contestan
  que no están soportados; el MT7603 no tiene reglas.
- Ahorro de energía con el punto, convivencia con Bluetooth, A-MSDU, VHT de 160.
