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
región con su tope de potencia, reinicio, suspender y reanudar, desconexión.
En MT76x2 y MT76x0 por PCIe, detección de radar (`radar.rs`) para ofrecer red
propia en los canales que la piden. El ahorro de energía de estación lo marca el
servicio; el chip no se duerme.

## Se toca libremente
Identificadores, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
`phy.rs` y `x0.rs`: valores y orden de la radio y sus calibraciones.
`tablas0.rs` son datos de la radio del MT76x0. `radar.rs`: los patrones son datos
regulatorios; no se ajustan sin fuente.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- MT7603 por USB: no hay controlador público del que sacar los datos; no tiene
  regla. Del MT7603 PCIe no se hace la recalibración periódica por temperatura
  ni la detección de bloqueos del MAC; su WEP la cifra el servicio. Su firmware
  (`mt7603_e1.bin`, `mt7603_e2.bin`) no viene en `linux-firmware`: si falta, el
  arranque lo dice.
- Detección de radar por USB (los motores avisan por una interrupción que solo
  hay en PCIe) y en el MT7630 (no tiene 5 GHz): no se ofrece red propia en esos
  canales. No se ha probado contra un generador de pulsos.
- MT76x0: potencias por tasa de tabla de región (se usa el tope del país).
- Que el chip se duerma entre balizas, convivencia con Bluetooth, armado de
  A-MSDU en el chip, VHT de 160.
