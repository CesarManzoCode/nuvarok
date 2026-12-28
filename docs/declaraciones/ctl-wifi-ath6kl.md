---
id: ctl-wifi-ath6kl
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/ath6kl
depende_de: [controlador, biblioteca, comun-qualcomm-wifi]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-ath6kl

## Qué hace y qué promete
Las Wi-Fi Atheros AR6003 (2.0 y 2.1.1) y AR6004 (1.0 a 1.3 y 3.0), por USB y
SDIO. El firmware es el que asocia: el módulo sube sus imágenes y el dato de
placa de `ath6k/`, busca, conecta, pone las claves, ofrece un punto de acceso,
ahorra energía, sigue la región y vuelve a arrancar si el firmware se cae. Las
tramas van y vienen como Ethernet. Una interfaz a la vez.

## Se toca libremente
Capacidades declaradas y plazos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `chip.rs`: las órdenes WMI van por posición y algunas cambian con las
  capacidades que declara el firmware.
- `sdio.rs`: leer el anticipo y vaciar el buzón van juntos; un mensaje sin leer
  detiene los demás.

## Pruebas
Ninguna. Sin compilar y sin probar en hardware. Los datos se cotejaron como
dice [I-097](../investigacion/externa/I-097.md).

## Lo que falta
- Todos los datos salen por la cola de mejor esfuerzo: no se usan las de WMM.
- Sin modo monitor y sin estación y punto de acceso a la vez.
- Solo WEP, TKIP y CCMP-128.
- El linux-firmware de esta máquina solo trae, de la serie AR600x, imágenes
  sueltas; las que falten se dicen por su nombre al arrancar.
