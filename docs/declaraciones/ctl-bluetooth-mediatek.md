---
id: ctl-bluetooth-mediatek
tipo: declaracion
capa: pieza
codigo: usuario/controladores/bluetooth/mediatek
depende_de: [controlador, bluetooth-transporte]
decisiones: [D-011, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-bluetooth-mediatek

## Qué hace y qué promete

Los Bluetooth de MediaTek (7663, 7668, 7902, 7920, 7921, 7922, 7925): órdenes
WMT, firmware de `mediatek/`, encendido de la función y, por USB, reinicio del
subsistema al recuperar. Por USB, por el SDIO propio de MediaTek y por UART con
tramas STP (solo 7663 y 7668). Fuentes: I-114.

## Se toca libremente
- Textos, plazos y la tabla de reglas.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- Por USB la respuesta WMT no llega por interrupción: se pide por control.
- La regla `PRP0001` es genérica y va con la preferencia más baja; el módulo
  rechaza lo que no declare ser suyo.

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| Voz ISO por la interfaz 2 de USB | se usa la interfaz de voz común |
| Reinicio por GPIO en SDIO | se reinicia la tarjeta |
| Ajustes PCM de la voz por SDIO | no se mandan: la voz va por HCI |
| Volcado entero | se cuenta su tamaño y se avisa la avería |
| 7920 y 7922 por SDIO | no hay regla ni camino: no soportado |
| Probar en una máquina | sin probar |

## Pruebas
Ninguna.
