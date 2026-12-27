---
id: ctl-bluetooth-realtek
tipo: declaracion
capa: pieza
codigo: usuario/controladores/bluetooth/realtek
depende_de: [controlador, bluetooth-transporte]
decisiones: [D-011, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-bluetooth-realtek

## Qué hace y qué promete

Los Bluetooth de Realtek (8723, 8761, 8821, 8822, 8851, 8852, 8922): reconoce el
chip por su versión y ROM, arma el parche de `rtl_bt` en sus dos formatos con la
configuración y lo baja. Por USB, UART H5 y SDIO. Fuentes: I-114.

## Se toca libremente
- La tabla de chips y la de reglas; textos.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- El índice de cada trozo de la bajada vuelve de 0x7f a 1, no a 0.

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| Identificadores SDIO | no hay regla: solo si se le asigna la tarjeta |
| Fijar la dirección por SDIO | se usa la del chip; si es cero se avisa |
| Volcado entero | la avería lleva el primer suceso; el resto se pierde al recuperar |
| Despertar por la línea GPIO en UART | no se ata la interrupción |
| 8822E | no está en la tabla: chip no soportado |
| Reinicio por GPIO en USB | se reinicia el puerto |
| Probar en una máquina | sin probar |

## Pruebas
Ninguna.
