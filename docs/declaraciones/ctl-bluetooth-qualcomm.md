---
id: ctl-bluetooth-qualcomm
tipo: declaracion
capa: pieza
codigo: usuario/controladores/bluetooth/qualcomm
depende_de: [controlador, bluetooth-transporte]
decisiones: [D-011, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-bluetooth-qualcomm

## Qué hace y qué promete

Los Bluetooth de Qualcomm y Atheros: AR3011 y AR3012 (programación por USB),
ROME, WCN685x y WCN785x (parche y ajustes por USB) y QCA2066 y QCA6390 por
UART H4, con los archivos de `qca/` y `ar3k/`. Fuentes: I-114.

## Se toca libremente
- Textos y la tabla de reglas.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- Los ajustes se modifican antes de bajarlos: velocidad de la línea, sin sueño
  en banda ni sueño profundo, porque H4 no los lleva.

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| Sueño en banda (IBS) por UART | apagado en los ajustes |
| Chips UART WCN3990, WCN6750, WCN6855 y WCN7850 (necesitan reguladores) | sin regla |
| Encender el chip UART por GPIO | se supone encendido |
| Dirección propia de un chip sin grabar | se avisa |
| Probar en una máquina | sin probar |

## Pruebas
Ninguna.
