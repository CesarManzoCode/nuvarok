---
id: ctl-bluetooth-intel
tipo: declaracion
capa: pieza
codigo: usuario/controladores/bluetooth/intel
depende_de: [controlador, bluetooth-transporte]
decisiones: [D-011, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-bluetooth-intel

## Qué hace y qué promete

Los Bluetooth de Intel de Wilkins Peak a Scorpius: parche `.bseq` en los de ROM,
bajada firmada (`.sfi`) en los de cargador, arranque de una o dos imágenes,
ajustes `.ddc` y máscara de sucesos. Por USB y por PCIe (`pcie.rs`, transporte
propio). Fuentes de los datos: I-114.

## Se toca libremente
- Textos, plazos y la tabla de reglas.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- Por PCIe los índices de las colas vuelven a cero en cada cambio de etapa; un
  envío tiene que verse terminado antes.
- Por USB el cargador recibe la orden 0xfc09 por bulk y contesta también por
  bulk (`Usb::modo_cargador`).

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| Archivo `unlocker.sfi` de los chips con la API cerrada | no se sube; la bajada normal falla con lo que diga el cargador |
| Orden DSBR (ajustes que salen de la UEFI) | no se manda |
| Volcado entero y registros de depuración por PCIe | solo se avisa la avería; sin memoria de depuración |
| Despertar el equipo desde PCIe | `capacidades().despierta` es falso |
| Luz de los 07dc, 0a2a y 0aa7 al apagar | la familia no tiene paso de apagado |
| Reiniciar al cargador un firmware colgado | se reinicia el transporte y se vuelve a ajustar |
| Probar en una máquina | sin probar |

## Pruebas
Ninguna.
