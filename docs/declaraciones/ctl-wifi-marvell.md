---
id: ctl-wifi-marvell
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/marvell
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-marvell

## Qué hace y qué promete
Las Wi-Fi de Marvell de la familia mwifiex: 88W8766, 8897 y 8997 por PCIe;
8766, 8797, 8801 y 8997 por USB; 8787, 8797, 8801, 8887, 8897 y 8997 por SDIO.
Carga el firmware, busca, conecta abierto, WEP, WPA y WPA2 (personal y de
empresa), OWE, WPA3 (SAE) y 802.11r donde el firmware deja autenticar (el 8997
por SDIO), 802.11n y 802.11ac con agregación, punto de acceso abierto o
WPA2-CCMP a la vez que la estación, claves, ahorro, región, potencia de emisión,
señal, recarga tras una caída, suspender y reanudar. Recibe en orden y deshace
las tramas agregadas.

## Se toca libremente
Capacidades declaradas y plazos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- El firmware atiende una orden a la vez: `control.rs` las pone en cola y
  atiende los avisos que llegan mientras espera.
- `pcie.rs`: cada chip cuenta las vueltas de sus anillos a su manera (lleno y
  vacío cambian de condición).
- `sdio.rs`: leer el estado de la interrupción lo borra; lo leído se atiende
  entero.

## Pruebas
Sin pruebas en hardware. En esta máquina no está el directorio de firmware
`mrvl`.

## Lo que falta
- WPA3 (SAE) y 802.11r fuera del 8997 por SDIO, y la suite de 192 bits:
  `conectar` contesta que no están soportados.
- Sin comprobar en el chip: SAE con clave externa (`SAE-EXT-KEY`) y si el
  firmware avisa la reasociación tras un cambio rápido.
- Modo monitor: contesta que no está soportado.
- Al suspender no se pone el firmware en espera (no despierta al equipo por la
  red); si se quedó sin corriente, se vuelve a cargar.
- Volcado de la memoria del chip: ante el aviso de fallo se recarga sin volcar.
- Por SDIO no se agregan varios puertos en una transferencia.
- Por USB, tras reiniciar el puerto el chip vuelve a presentarse y se toma de
  nuevo; una caída del firmware no se recupera sin eso.
- Los nombres de firmware antiguos de algunos chips (versiones distintas de la
  pedida) no se prueban.
