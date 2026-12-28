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
RT3290, RT3390, RT3593 de tres cadenas, RT5390, RT5392, RT5592) y USB (RT2870, RT3070, RT3370, RT3572,
RT5370, RT5372, RT5572). Firmware, EEPROM y eFuse, sintonía de cada radio,
2,4 y 5 GHz hasta 40 MHz, estación, punto de acceso y monitor, claves WEP,
TKIP y CCMP, agregación, búsqueda, región con su tope de potencia, sueño entre
balizas (`siesta.rs`), reinicio, suspender y reanudar, desconexión.

Los anteriores (`src/antiguos`), solo 802.11a/b/g: RT2400 y RT2500 por PCI,
RT2570 por USB, RT2561 y RT2661 por PCI y RT2573 por USB. Estación, punto de
acceso y monitor hasta 54 Mb/s; el servicio cifra, numera y elige la tasa; como
estación se duermen entre balizas. En
RT2570 y RT2573, que no dicen cómo salió cada envío, la tasa que pide el
servicio se baja según la señal que llega del otro extremo.

## Se toca libremente
Identificadores, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
`radio.rs`, `tablas.rs` y `antiguos/tablas.rs`: registros de radio y de banda base
por chip y revisión. `antiguos/mac61.rs` sirve a dos familias: un cambio se revisa
en las dos.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- En los anteriores al RT2800: claves en el chip (cifra el servicio), ajuste
  continuo de la ganancia del receptor, RTS, interruptor físico, luces y búsqueda propia (el servicio cambia de canal).
- Balizas de más de 232 bytes en RT2561, RT2661 y RT2573: contestan error.
- En RT2570 y RT2573, «acusada» en un envío marcado solo dice que se entregó al
  chip.
- RT3573 (USB), RT3883, RT3352, RT5350 y RT6352, y las radios que solo usan.
- En el RT3593: compensación de potencia por temperatura, conformación de haz y
  tasas de respaldo de la tercera cadena (MCS 16 a 23).
- Interruptor físico de la radio (GPIO 2), luces de banda del RT3572.
- Armado de A-MSDU en el chip (los junta el servicio), cuenta de reintentos del
  chip, ajustes de convivencia con Bluetooth.
- Red propia en canales con radar: el controlador de referencia no tiene
  detección para Ralink; se rechazan.
- No se comprueban repeticiones en las tramas que descifra el chip.
