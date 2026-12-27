---
id: ctl-wifi-ralink
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/ralink
depende_de: [mediatek-wifi, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-380]
zonas_protegidas: []
---

# ctl-wifi-ralink

## Qué hace y qué promete
La familia RT2800 de Ralink: PCI y PCIe (RT2760 a RT2890, RT3060 a RT3092,
RT3290, RT3390, RT5390, RT5392, RT5592) y USB (RT2870, RT3070, RT3370, RT3572,
RT5370, RT5372, RT5572). Firmware, EEPROM y eFuse, sintonía de cada radio,
2,4 y 5 GHz hasta 40 MHz, estación, punto de acceso y monitor, claves WEP,
TKIP y CCMP, agregación, búsqueda, región, reinicio, suspender y reanudar,
desconexión.

## Se toca libremente
Identificadores, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
`radio.rs` y `tablas.rs`: registros de radio y de banda base por chip y revisión.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- RT2400, RT2500, RT2561, RT2661, RT2570 y RT2573: se reconocen y contestan que
  no están soportados.
- RT3593, RT3883, RT3352, RT5350 y RT6352, y las radios que solo usan.
- Interruptor físico de la radio (GPIO 2), luces de banda del RT3572.
- A-MSDU, cuenta de reintentos del chip, ajustes de convivencia con Bluetooth,
  ahorro de energía con el punto.
- No se comprueban repeticiones en las tramas que descifra el chip.
