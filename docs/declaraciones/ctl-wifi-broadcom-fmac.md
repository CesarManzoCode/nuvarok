---
id: ctl-wifi-broadcom-fmac
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/broadcom-fmac
depende_de: [broadcom-bus, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-broadcom-fmac

## Qué hace y qué promete
Las Wi-Fi de Broadcom y Cypress con el MAC en su firmware, por PCIe (anillos
`msgbuf`) y por USB (BCDC), BCM4329 a 4389 y las de Apple. Carga firmware,
NVRAM y CLM; busca, conecta (WPA2 en el firmware, WPA3 con SAE externo donde
hace falta), punto de acceso, claves, ahorro, región, caídas con recarga,
suspender y reanudar. Si falta un firmware dice cuál.

## Se toca libremente
Reglas de identificadores y nombres de firmware, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `pcie.rs`: la ventana del BAR 0 la comparten todos los accesos; el orden de
  arranque (NVRAM, semilla, vector) no se cambia.
- `msgbuf.rs`: índices y longitudes los escribe el chip: se comprueban.

## Pruebas
Sin pruebas en hardware.

## Lo que falta
- SDIO (Raspberry Pi y muchos teléfonos): usa la función 1 y la 2, y la
  interfaz SDIO entrega una sola. El módulo contesta que no está soportado.
- Firmware y NVRAM con nombre de placa (necesitan DMI o árbol de aparatos): solo
  se piden los genéricos y, si faltan, se dice cuál.
- Modo monitor: contesta que no está soportado.
- No se declaran las capacidades HT, VHT ni HE de cada banda.
- Una sola interfaz a la vez.
- Claves por estación del punto de acceso del firmware.
- Canales de 6 GHz.
