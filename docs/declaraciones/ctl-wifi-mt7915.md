---
id: ctl-wifi-mt7915
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/mt7915
depende_de: [mediatek-wifi, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-mt7915

## Qué hace y qué promete
MediaTek MT7915 y MT7916 (MT7906) por PCIe. Firmware, calibración de la memoria
de fábrica o de referencia, una o dos radios (una banda a la vez en uso),
2,4 y 5 GHz hasta 80 MHz con HT y VHT, estación, punto de acceso y monitor,
claves TKIP, CCMP y GCMP, agregación, búsqueda, reinicio tras caída, suspender
y reanudar, desconexión.

## Se toca libremente
Identificadores y nombres de firmware, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `tarjeta.rs`: ventanas de registros y formato del descriptor de envío.
- `ordenes.rs`: cuerpos que interpreta el firmware; el orden de los registros de
  una estación importa.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- 802.11ax, 160 MHz y 6 GHz; las dos bandas a la vez.
- MT7615, MT7611, MT7996, MT7992 y MT7990: se reconocen y contestan que no están
  soportados. La segunda función PCIe del MT7916 no se usa.
- Detección de radar, tablas de potencia, protección térmica, datos de
  calibración previa, WEP, BIP en el chip, ahorro de energía.
