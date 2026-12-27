---
id: ctl-wifi-realtek-n-sdio
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/realtek-n-sdio
depende_de: [controlador, biblioteca, realtek-wifi-n]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-realtek-n-sdio

## Qué hace y qué promete
El WiFi por SDIO Realtek 8723BS. Pone el transporte (función 1: registros
locales, registros del chip y las memorias de tramas por cola, con la cuenta de
páginas libres) y la lista de aparatos; lo demás es
[realtek-wifi-n](realtek-wifi-n.md).

## Se toca libremente
La lista de identificadores y plazos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- Antes de escribir una trama hay que tener páginas libres para su cola.
- Los accesos a registros sin alinear van byte a byte.

## Pruebas
Ninguna automática, nunca compilado y nada probado en hardware. Datos según
[I-095](../investigacion/externa/I-095.md).

### Lo que falta
- 8189ES y 8189FS: se toman y se rechazan. Su firmware solo viene dentro del
  controlador del fabricante, no en linux-firmware.
- Juntar varias tramas en una escritura.
- Despertar por la interrupción de la tarjeta.
- Lo que falta de [realtek-wifi-n](realtek-wifi-n.md).
