---
id: ctl-sonido-intel-dsp
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/intel-dsp
depende_de: [biblioteca, controlador, codec-hda, sof, soundwire, codecs-soc, ctl-sonido-hda]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-sonido-intel-dsp

## Qué hace y qué promete

El audio de los Intel con DSP (de Apollo Lake a Panther Lake) con el firmware
SOF. Toma el aparato PCI entero por su identificador, así que no compite con
[ctl-sonido-hda](ctl-sonido-hda.md), que sirve a los demás; comparte con él el
código del controlador HD Audio incluyendo sus archivos (no los de la tarjeta).

Elige solo: usa el DSP si la clase es 0x0401, si la tabla NHLT describe
micrófonos digitales o I²S, si no hay códec HD Audio que no sea el de la
gráfica, o sin NHLT si la clase no es 0x0403; si no, HD Audio simple. Sin el
firmware queda en HD Audio simple y dice qué archivos faltan.

Con DSP: carga (IPC 3 o 4) por ROM y HDA de carga de código, topología elegida
por plataforma, códecs y micrófonos presentes, PCM, volumen, DMIC, SSP, HD Audio
y HDMI (por el DSP si la topología trae su PCM, directo si no), SoundWire,
ahorro (D0i3 sin flujos), suspensión y despertar (carga otra vez y rehace los
flujos) y recuperación del firmware caído hasta tres veces.

Puertos: HD Audio 0..15, SoundWire `0x100 + enlace*16 + número`, I²S `0x200`
(códec) y `0x201` (amplificador). Los periféricos SoundWire los maneja con
[codecs-soc](codecs-soc.md) (`codec_incluido`).

Fuentes: [I-111](../investigacion/externa/I-111.md).

## Se toca libremente
Textos, plazos de espera y la lista de amplificadores.

## No tocar sin revisar
Sin zonas protegidas todavía: no hay un equipo Intel donde probarlo.

## Dónde tener más cuidado
El arranque del DSP (núcleos, ROM, DMA de carga) y el orden al apagar: parar los
DMA antes de soltar su memoria.

## Lo que falta
- Bay Trail, Cherry Trail y Broadwell: son aparatos ACPI sin dominio de DMA;
  contesta `NoSoportado`.
- El módulo busca la tabla NHLT en un recurso `acpi` que el servicio de sonido no
  le entrega todavía: sin él decide como si no hubiera NHLT y en IPC 4 los DMIC y
  SSP contestan `NoSoportado`.
- El firmware SOF de Intel y sus topologías (paquete `sof-firmware`) no están en
  la máquina de César.
- Por el DSP solo muestras de 16 o 32 bits.
- Que el catálogo prefiera esta regla (identificador PCI) a la de clase de
  `ctl-sonido-hda` se supone y no está probado.

## Pruebas
No tiene. Sin compilar ni probar.
