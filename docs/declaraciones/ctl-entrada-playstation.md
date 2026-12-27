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

El movimiento de DualShock 4 y DualSense sale con la calibración del mando, en 8192 unidades por g
y 1024 por grado/s. En DualSense por USB el audio lo mueve [ctl-sonido-usb-audio](ctl-sonido-usb-audio.md):
este módulo manda la salida al altavoz o a los auriculares según haya puestos, el botón de
micrófono lo calla y enciende su luz, y con los motores a cero deja la vibración fina en manos de
los canales 3 y 4 del audio.

## Se toca libremente
Colores, textos y zonas muertas.

## No tocar sin revisar
Disposición de los informes y la suma CRC de los de Bluetooth.

## Dónde tener más cuidado
Por Bluetooth, el informe completo solo llega tras pedir un informe de característica.

## Lo que falta
- El DualShock 3 da la aceleración en crudo, sin calibrar.
- Quien reproduzca vibración fina tiene que mandar sonido a los canales 3 y 4; la familia
  `entrada` no tiene operación para eso.
- Altavoz y micrófono del DualShock 4, y todo el audio por Bluetooth.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
