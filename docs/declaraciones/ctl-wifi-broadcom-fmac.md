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
`msgbuf`), USB (BCDC) y SDIO (funciones 1 y 2 con SDPCM), BCM4329 a 4389 y las
de Apple. Carga firmware, NVRAM y CLM; declara lo que el chip sabe (HT, VHT, HE,
6 GHz); busca, conecta (WPA2 en el firmware, WPA3 con SAE externo donde hace
falta), estación y punto de acceso a la vez y varios puntos si el firmware lo
permite, claves (también por estación del punto), monitor, ahorro, región,
caídas con recarga, suspender y reanudar. Si falta un firmware dice cuál.

El firmware, la NVRAM y el CLM se piden primero con el nombre de la placa
(`brcm/<chip>.<fabricante>-<modelo>.<ext>`, con lo que dice SMBIOS, como los
nombra linux-firmware) y si no está, con el general. El nombre del equipo lo
pone el servicio `wifi` al entregar la función PCIe o SDIO
(`PciConFirmware`, `SdioConEquipo`).

Por SDIO necesita que el anfitrión entregue la segunda función
(`AparatoSdio::hermana`) y que la identidad publicada traiga el número de
función (`Identidad::en_funcion`): las reglas toman la función 1.

## Se toca libremente
Reglas de identificadores y nombres de firmware, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `pcie.rs`: la ventana del BAR 0 la comparten todos los accesos; el orden de
  arranque (NVRAM, semilla, vector) no se cambia.
- `msgbuf.rs`: índices y longitudes los escribe el chip: se comprueban.
- `sdio.rs`: créditos y largos de SDPCM los dice el chip; el reloj del plano de
  fondo se pide antes de tocar su memoria.

## Pruebas
Sin pruebas en hardware.

## Lo que falta
- Nombre de placa: la lista de excepciones de brcmfmac para equipos cuyo SMBIOS
  no los distingue (tabletas y mini PC con textos genéricos) no está; en ellos
  solo se piden los genéricos. Sin SMBIOS (máquinas con árbol de aparatos) y por
  USB, también.
- Monitor: solo con firmware que lo sabe y por el bus que entrega sus tramas; en
  los demás contesta que no está soportado.
- Ahorro del punto de acceso y filtrar tramas fuera del monitor: contestan que no.
- La suite de 192 bits, y en el punto de acceso otra cosa que abierto o WPA2-CCMP
  donde el firmware no hace más.
