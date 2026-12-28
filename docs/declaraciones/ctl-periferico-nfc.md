---
id: ctl-periferico-nfc
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/nfc
depende_de: [controlador, comun-periferico, biblioteca, nfc]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-periferico-nfc

## Qué hace y qué promete

Lectores NFC; lo que dicen los chips y las etiquetas está en [nfc](nfc.md).

| Archivo | Aparatos |
|---|---|
| `pn533` | PN533 y SCL3711 (04cc:2533, 04e6:5591), PaSoRi 054c:02e1, ACR122U 072f:2200 (PN532 dentro de CCID) |
| `port100` | Sony RC-S380 (054c:06c1 y 06c3): anticolisión, activación e ISO-DEP en el módulo |
| `nci` | NXP NPC100, PN547, PN7120, PN7150 por I²C (ACPI `NXP1001`, `NXP1002`, `NXP7471`) |
| `bus53x` | PN532 de placa por I²C o SPI (`PRP0001` con `compatible` `nxp,pn532`, `nxp,pn532-i2c`, `nxp,pn533-i2c`) |

- Tipos 1 a 4 en todos; tipo 5 (ISO 15693) solo por NCI.
- Emulación de etiqueta tipo 4 en PN532, RC-S380 y NCI (escucha A con el ISO-DEP del chip y
  la ruta del protocolo hacia el equipo).
- NCI: tres líneas GPIO en el orden del `_CRS` (interrupción, firmware, encendido).

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Plazos.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Los lectores USB se hablan con llamadas con espera, en tramos cortos.
- La orden de un PN53x que vence se abandona con un ACK; el ACR122 no tiene cómo.
- Por SPI el PN532 habla con el bit bajo primero: se invierte en el módulo, a 1 MHz.
- Por I²C y SPI se pregunta si hay algo; no se usa la línea de interrupción.

### Lo que falta
- Nada se compiló ni se probó.
- Actualizar el firmware de los NXP.
- PN532 por serie: se usa desde un programa con `nfc::hsu`, no desde este módulo.
- RC-S380 no lee ISO 15693.

## Pruebas
Ninguna propia.
