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
  generaciones), RT722, RT1308, RT1316, RT1318, RT5682, CS42L42, CS42L43,
  MAX98373, CS35L56 y CS35L63.
- I²C o SPI: ES8316/ES8336, ES8326, DA7219, NAU8825, RT5640, RT5645, RT5650,
  RT5682, CS42L42, WM8960, MAX98373, MAX98390, RT1011, RT1015, TAS2563,
  TAS2781, AW88399, CS35L56/L63.

Firmware y calibración que se leen: `dsm_param.bin` (MAX98390);
`tas25xxRCA1.bin` (necesario), `tas25xx_coef.bin` (programa del DSP) y, para su
calibración, primero la que la fábrica dejó en variables UEFI (Lenovo, Dell, HP)
y si no `tas25xx_cal_0xDD.bin`; del CS35L56 y CS35L63, el parche (`.wmfw`) y el
ajuste (`.bin`) de `cirrus/` nombrados por el subsistema de la máquina y el
amplificador, y su calibración de la variable UEFI; `aw88399_acf.bin` (necesario; la
calibración de tensión sale del propio chip); `cs42l43.bin` (si el códec no
trae ya su programa; tras cargarlo puede tener que aparecer otra vez en el
bus). El subsistema, el enlace y las variables UEFI los da la tarjeta
(`maquina::Maquina`), con lo que el servicio de [sonido](sonido.md) le entrega
ya leído: esta biblioteca no recibe el recurso de las variables
([E-423](../errores/E-423.md)). `calibracion` es la lista única de las variables
de calibración: la usa quien las lee y quien las interpreta.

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
Chips sin controlador (`codec_i2c` y `codec_soundwire` contestan `NoSoportado`):
- AW88261 y AW88395: solo se describen por árbol de dispositivos, no por ACPI.
- CS42L43B.
- MAX98357A y MAX98360A no tienen registros: no hay nada que manejar aquí; su
  pata de encendido queda como la deja el firmware.

De los manejados:
- Sin interrupciones propias de clavija ni botones; la clavija se mira donde el
  chip la da, y los RT5640 y RT5645 no la detectan.
- RT5640, RT5645 y RT5682: el camino de micrófono es fijo, sin DMIC.
- CS42L43: sin medida de carga, botones, salida óptica, entrada de línea ni
  SPDIF; DMIC solo en su segunda entrada PDM.
- CS42L42, ES8326 y NAU8825: no distinguen auriculares de diadema; se ofrece el
  micrófono.
- ES8326 solo con los relojes maestros 11,2896, 12,288 y 19,2 MHz.
- WM8960: sin PLL (pide un reloj maestro múltiplo) ni clavija.
- TAS2563 y TAS2781: solo el primer amplificador de un aparato con varios; solo
  el primer programa y ajuste; sin la comprobación de la suma de la memoria de
  coeficientes.
- CS35L56 y CS35L63: no se piden los archivos que además distinguen el altavoz
  montado o numeran los amplificadores de I²C (quedan los de la placa o los
  generales, o el ajuste de la ROM); con el chip cerrado la calibración la pone
  el arranque de la máquina.
- MAX98390 sin `dsm_param.bin` suena sin la protección de la placa. RT1011 y
  RT1015 sin calibración del altavoz, y el RT1011 sin volumen. AW88399 sin
  calibrar la impedancia del altavoz.
- El archivo del AW88399 se busca por dirección I²C, sin número de bus.
- RT1308, RT1316, RT1318: sin los coeficientes de protección de la máquina.
- RT712/RT722: sin repetir la calibración si la primera no termina.
- Lo que depende de propiedades ACPI de la placa (polaridad de la clavija,
  tensión de micrófono) usa el valor por defecto.

## Pruebas
No tiene. Sin compilar ni probar.
