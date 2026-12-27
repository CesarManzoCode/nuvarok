---
id: codecs-soc
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/codecs-soc
depende_de: [biblioteca, controlador, soundwire]
decisiones: [D-011, D-029, D-035]
errores: [E-314]
zonas_protegidas: []
---

# codecs-soc

## Qué hace y qué promete

Los códecs y amplificadores de un DSP de audio, por I²C, SPI o SoundWire, detrás
del trait `CodecSonido`. `codec_i2c`, `codec_spi`, `codec_soundwire`,
`hay_soundwire` y `hay_acpi` son lo que usan las tarjetas (Intel, AMD) y
[ctl-sonido-codecs](ctl-sonido-codecs.md). `motor` pone lo común (volumen,
enlaces, clavija, suspensión, informe); cada chip es una tabla (`tabla`) o un
tipo propio.

Manejados:
- SoundWire: RT700, RT711, RT711-SDCA, RT712/713/716/717, RT714/715 (las dos
  generaciones), RT722, RT1308, RT1316, RT1318, MAX98373, CS35L56 y CS35L63.
- I²C o SPI: ES8316/ES8336, ES8326, DA7219, NAU8825, MAX98373, CS35L56/L63.

El volumen nunca pasa de 0 dB. Al despertar se arranca el chip otra vez.
Fuentes: [I-111](../investigacion/externa/I-111.md).

## Se toca libremente
Nombres de puntos y textos.

## No tocar sin revisar
Sin zonas protegidas todavía: ningún chip se probó.

## Dónde tener más cuidado
Los valores de arranque de los amplificadores y todo tope de volumen: un error
puede dañar altavoces u oídos.

## Lo que falta
Chips sin controlador (`codec_i2c` y `codec_soundwire` contestan `NoSoportado`
con su nombre):
- RT5640, RT5645, RT5682 (I²C y SoundWire), CS42L42, CS42L43.
- MAX98390, RT1011, RT1015, TAS2563, TAS2781, AW88xxx.
- WM8960: no tiene identificador ACPI en las fuentes; nada lo elige.
- CS35L41: se reconoce y no se enciende, porque faltan los datos del elevador de
  tensión de la placa.
- MAX98357A y MAX98360A no tienen registros: no hay nada que manejar aquí; su
  pata de encendido queda como la deja el firmware.

De los manejados:
- Sin interrupciones propias de clavija ni botones.
- CS35L56: no se carga firmware ni calibración (suena con el ajuste de su ROM).
- RT1308, RT1316, RT1318: sin los coeficientes de protección de la máquina.
- ES8326 y NAU8825: no distinguen auriculares de diadema; se ofrece el micrófono.
- ES8326 solo con los relojes maestros 11,2896, 12,288 y 19,2 MHz.
- RT712/RT722: sin repetir la calibración si la primera no termina.
- Módulos y tablas que dependen de propiedades ACPI de la placa (polaridad de la
  clavija, tensión de micrófono) usan el valor por defecto.

## Pruebas
No tiene. Sin compilar ni probar.
