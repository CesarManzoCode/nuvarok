---
id: ctl-wifi-ath9k-htc
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/ath9k-htc
depende_de: [atheros-hal, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-ath9k-htc

## Qué hace y qué promete
Los adaptadores USB con AR9271 y con AR7010 (con AR9280 o AR9287): sube el
firmware, habla con él (HTC y WMI) y maneja el chip con `atheros-hal`. Estación,
punto de acceso y monitor; 802.11n con agregación; claves; reinicio ante
cuelgue; suspender, reanudar y desenchufe.

Firmware, en `ath9k_htc/`: `htc_9271-1.4.0.fw` o `htc_9271.fw`, y
`htc_7010-1.4.0.fw` o `htc_7010.fw`. Hace falta la versión 1.3 o más; si no
está, el error dice qué archivo falta.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- Los registros se escriben a través del firmware: agrupar las escrituras
  importa, y ninguna espera puede suponer acceso inmediato.
- Los envíos llevan créditos del firmware: sin ellos no se manda.

## Pruebas
Ninguna automática y nada probado en hardware.

### Lo que falta
- Radares: no los detecta, así que no abre punto de acceso donde hace falta
  buscarlos.
- Ahorro de la radio: apagado, como el manejo de referencia (`ps_enable=0`).
- Los adaptadores que se presentan primero como disco (`0cf3:20ff`) no se
  expulsan para que aparezcan como Wi-Fi.
- Fragmentar al enviar, varios enlaces y seguir solo un cambio de canal.
- Lo del chip que falta, en [atheros-hal](atheros-hal.md).
