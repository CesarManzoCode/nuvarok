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
PCIe, USB y (7921, 7902) SDIO; MT7925 (Wi-Fi 7) por PCIe y USB, y MT7927
(MT6639) por PCIe y USB. Carga parche y firmware y las tablas de país del
firmware (CLC); busca con el firmware, estación y punto de acceso, monitor,
claves WEP, TKIP, CCMP y GCMP, agregación, HT, VHT y HE, EHT y conexión por dos
enlaces en MT7925 y MT7927 (320 MHz en 6 GHz en el 7927), 2,4, 5 y 6 GHz,
ahorro de energía del firmware, tope de potencia por tasa, reinicio tras caída,
suspender y reanudar, desconexión. Si falta un firmware dice cuál.

## Se toca libremente
Identificadores y nombres de firmware, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `sdio.rs`: antes del firmware los registros van por el buzón y después por
  órdenes; cada envío se cuenta contra las páginas libres del chip.
- `wifi7*.rs`: el MT7925 usa solo órdenes unificadas y otros descriptores.
- `tarjeta.rs`: el orden de arranque (propiedad, reinicio de la radio, anillos)
  no se cambia; el del MT7927 es otro.
- `ordenes.rs` y `estaciones.rs`: cuerpos que interpreta el firmware.
- `potencia.rs`: formato de las tablas CLC; un error aquí cambia lo que se emite.

## Pruebas
Ni compilado ni probado en hardware.

## Lo que falta
- MT7928 (MT7935): se reconoce y contesta que linux-firmware no trae su firmware
  (`mediatek/mt7928/WIFI_RAM_CODE_MT7935_1_1.bin`,
  `WIFI_MT7935_PATCH_MCU_1_1_hdr.bin`, `CBMCU_CODE_MT7935_1_1.bin`,
  `WIFI_MT7935_PHY_RAM_CODE_1_1.bin`).
- Multienlace: se envía solo por el enlace principal, no hay EMLSR y el uso del
  otro depende del firmware. El 320 MHz y el MT7927 no se han probado.
- Red propia en canales con radar: el controlador de referencia no tiene
  detección para estos chips; se rechazan.
- SAR.
- Convivencia con Bluetooth: la lleva el firmware; no se le mandan preferencias.
- Claves de integridad (BIP): el servicio firma y comprueba siempre él.
