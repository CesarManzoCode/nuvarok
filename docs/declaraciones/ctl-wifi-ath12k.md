---
id: ctl-wifi-ath12k
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/ath12k
depende_de: [controlador, biblioteca, comun-qualcomm-wifi]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-379]
zonas_protegidas: []
---

# ctl-wifi-ath12k

## Qué hace y qué promete
Las Wi-Fi 7 de ath12k por PCIe: WCN7850 hw2.0 y QCN9274 hw2.0. Sube el firmware
por MHI, busca en las tres bandas, asocia estaciones con un solo enlace, ofrece
un punto de acceso (también en canales con radar, que el firmware vigila), pone
claves, agrega, ahorra energía, sigue la región, suspende y vuelve a arrancar el
firmware si se cae.

## Se toca libremente
Capacidades declaradas, plazos y profundidad de anillos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `chip.rs`: el descriptor de recepción del WCN7850 y el del QCN9274 no tienen
  la misma forma.
- El chip traduce la dirección de cada búfer por un identificador que se le
  programa al arrancar (conversión por hardware).
- Los descriptores de enlace de MSDU vuelven al chip tras leerlos.

## Pruebas
Ninguna. Sin compilar y sin probar en hardware. Los datos se cotejaron como
dice [I-097](../investigacion/externa/I-097.md).

## Lo que falta
- Multienlace (MLO): se asocia con un solo enlace.
- Modo monitor: contesta que no está soportado.
- QCN9274 hw1.0 y QCC2072: se rechazan por su nombre.
- Una trama que ocupe más de un búfer de 2048 bytes se descarta.
- Sin señal por trama, sin registros sombra, sin ahorro del enlace PCIe y sin la
  calibración en frío.
- Un solo anillo de envío.
- El punto de acceso al que se une se busca por su dirección.
- Sin formación de haces, TWT ni umbrales PPE; las respuestas de sonda no se
  delegan.
- No se espera la confirmación de clave puesta ni la de par asociado.
- Lo que falta de [la común](comun-qualcomm-wifi.md).
