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
MediaTek MT7612, MT7632, MT7662, MT7602 (dos antenas) y MT7610, MT7630, MT7650
(una), por PCIe y USB, y MT7603 por PCIe (2,4 GHz, submódulo `m7603`).
Firmware, eFuse y calibraciones, 2,4 y 5 GHz hasta 80 MHz, estación, punto de
acceso y monitor, claves WEP, TKIP y CCMP en el chip, agregación, búsqueda,
región, reinicio, suspender y reanudar, desconexión.

## Se toca libremente
Identificadores, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
`phy.rs` y `x0.rs`: valores y orden de la radio y sus calibraciones.
`tablas0.rs` son datos de la radio del MT76x0.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- MT7603 por USB: no hay controlador público del que sacar los datos; no tiene
  regla. Del MT7603 PCIe no se hace la recalibración periódica por temperatura
  ni la detección de bloqueos del MAC. Su firmware (`mt7603_e1.bin`,
  `mt7603_e2.bin`) no viene en `linux-firmware`: si falta, el arranque lo dice.
- MT76x0: detección de radares y límites de potencia por tabla de región.
- Ahorro de energía con el punto, convivencia con Bluetooth, A-MSDU, VHT de 160.
