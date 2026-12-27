---
id: ctl-wifi-mt792x
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/mt792x
depende_de: [mediatek-wifi, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-380]
zonas_protegidas: []
---

# ctl-wifi-mt792x

## Qué hace y qué promete
MediaTek MT7921, MT7922, MT7920 y MT7902 (también como AMD RZ608 y RZ616), por
PCIe y USB. Carga parche y firmware; busca con el firmware, estación y punto de
acceso, monitor, claves TKIP, CCMP y GCMP, agregación, HT, VHT y HE, 2,4, 5 y
6 GHz, ahorro, región, reinicio tras caída, suspender y reanudar, desconexión.
Si falta un firmware dice cuál.

## Se toca libremente
Identificadores y nombres de firmware, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `tarjeta.rs`: el orden de arranque (propiedad, reinicio de la radio, anillos)
  no se cambia.
- `ordenes.rs` y `estaciones.rs`: cuerpos que interpreta el firmware.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- MT7925 y MT7927 (Wi-Fi 7): se reconocen y contestan que no están soportados.
- MT7663 (generación 1) y SDIO (7663s, 7921s).
- Potencias por tabla de región y SAR.
- Convivencia con Bluetooth: la lleva el firmware; no se le mandan preferencias.
- Claves de integridad (BIP): las usa el servicio.
