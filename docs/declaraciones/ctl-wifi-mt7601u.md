---
id: ctl-wifi-mt7601u
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/mt7601u
depende_de: [mediatek-wifi, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-380]
zonas_protegidas: []
---

# ctl-wifi-mt7601u

## Qué hace y qué promete
MediaTek MT7601U (USB, 2,4 GHz, un flujo). Firmware, eFuse, calibraciones por
temperatura, estación y monitor, claves WEP, TKIP y CCMP, agregación, búsqueda,
región con su tope de potencia, suspender y reanudar, desconexión. El ahorro de
energía de estación lo marca el servicio; el chip no se duerme.

## Se toca libremente
Identificadores, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
`phy.rs`: tablas y orden de calibración.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- Punto de acceso y una segunda interfaz: contestan que no están soportados.
- Que el chip se duerma entre balizas.
