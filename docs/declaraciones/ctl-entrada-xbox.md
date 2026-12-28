---
id: ctl-entrada-xbox
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/xbox
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-xbox

Módulo de la familia `entrada` ([entrada](entrada.md)) sobre [hid](hid.md). Investigación:
[I-121](../investigacion/externa/I-121.md).

## Qué hace y qué promete
- Xbox 360 con cable (XInput) y receptor inalámbrico de 360 (cuatro puestos que aparecen y se
  van, con batería): botones, ejes, gatillos, dos motores y luces de jugador.
- One, Series y Elite por cable (GIP): botones, ejes, gatillos, cuatro motores, la luz del botón
  de Xbox y la batería si la informan.
- El adaptador inalámbrico (`045e:02e6`, `02fe` y los incorporados `02f9`, `091e`): sube a su
  radio MT76 el firmware `xow_dongle.bin` de `/usr/lib/firmware` (si no está, el error dice que
  falta), emite la baliza y lleva hasta 16 mandos por GIP. Se empareja con su botón o con
  `Ajuste::Emparejar`; `Desemparejar` apaga el mando y libera su puesto.

## Se toca libremente
Textos y zonas muertas.

## No tocar sin revisar
Formatos y secuencias de arranque: se cotejan con la fuente antes de cambiarlos.

## Dónde tener más cuidado
Lo que llega del mando y de la radio es dato sin confianza. La secuencia de arranque de la radio
tiene pausas y esperas con tope: al iniciar y al despertar tarda segundos.

## Lo que falta
- La autenticación y el cifrado de GIP: un mando que los exija no funciona por el adaptador.
- Audio de los mandos y paquetes GIP partidos en varios.
- Los mandos enlazados no se recuerdan: tras dormir se vuelven a enlazar.
- One y Series por Bluetooth los entiende el HID genérico.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
