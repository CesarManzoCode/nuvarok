---
id: ctl-entrada-playstation
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/playstation
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-playstation

Módulo de la familia `entrada` ([entrada](entrada.md)) sobre [hid](hid.md). Investigación:
[I-121](../investigacion/externa/I-121.md).

## Qué hace y qué promete
DualShock 3 y 4 (también su adaptador), DualSense y Edge, por USB y por el canal de Bluetooth:
botones, ejes, gatillos, panel táctil (segundo aparato), movimiento, batería, barra de luz o luces
de jugador, motores y, en DualSense, efectos de gatillo.

## Se toca libremente
Colores, textos y zonas muertas.

## No tocar sin revisar
Disposición de los informes y la suma CRC de los de Bluetooth.

## Dónde tener más cuidado
Por Bluetooth, el informe completo solo llega tras pedir un informe de característica.

## Lo que falta
- El movimiento va en crudo, sin la calibración del mando.
- La vibración fina de DualSense por su canal de audio, el altavoz y el micrófono.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
