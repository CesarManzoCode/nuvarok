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
- One, Series y Elite por cable (GIP): botones, ejes, gatillos y cuatro motores.

## Se toca libremente
Textos y zonas muertas.

## No tocar sin revisar
Formatos y secuencias de arranque: se cotejan con la fuente antes de cambiarlos.

## Dónde tener más cuidado
Lo que llega del mando es dato sin confianza.

## Lo que falta
- El adaptador inalámbrico de Xbox (`045e:02e6`, `02fe`): es una radio Wi-Fi con su propio enlace,
  no escrito; el módulo contesta un error que lo dice.
- En GIP, batería y luces.
- One y Series por Bluetooth los entiende el HID genérico.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
