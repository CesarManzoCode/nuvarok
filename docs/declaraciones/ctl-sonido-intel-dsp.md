---
id: ctl-sonido-intel-dsp
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/intel-dsp
depende_de: [biblioteca, controlador, codec-hda, hda-comun, sof, soundwire, codecs-soc]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-sonido-intel-dsp

## Qué hace y qué promete

El audio de los Intel con DSP (de Apollo Lake a Panther Lake, y Bay Trail,
Cherry Trail y Broadwell) con el firmware SOF. En los primeros toma el aparato
PCI entero por su identificador, así que no compite con
[ctl-sonido-hda](ctl-sonido-hda.md), que sirve a los demás; comparte con él el
controlador HD Audio ([hda-comun](hda-comun.md)).

Elige solo: usa el DSP si la clase es 0x0401, si la tabla NHLT describe
micrófonos digitales o I²S, si no hay códec HD Audio que no sea el de la
gráfica, o sin NHLT si la clase no es 0x0403; si no, HD Audio simple. Sin el
firmware queda en HD Audio simple y dice qué archivos faltan.

Con DSP: carga (IPC 3 o 4) por ROM y HDA de carga de código, topología elegida
por plataforma, códecs y micrófonos presentes, PCM, volumen, DMIC, SSP, HD Audio
y HDMI (por el DSP si la topología trae su PCM, directo si no), SoundWire,
ahorro (D0i3 sin flujos), suspensión y despertar (carga otra vez y rehace los
flujos) y recuperación del firmware caído hasta tres veces.

Bay Trail, Cherry Trail y Broadwell (`atom.rs`, `tarjeta_atom.rs`) son un
aparato ACPI aparte, sin HD Audio: IPC 3, carga directa en la memoria del DSP,
buzón y timbres mirados sin interrupción, DMA por debajo de 2 GiB, posición por
el buzón, y los códecs y amplificadores I²S por SSP. La topología se carga al
aparecer el códec (en Bay Trail CR, primero la de SSP0).

El servicio le entrega leídas la tabla NHLT, el nombre del equipo y la
calibración de las variables UEFI (`Contexto::datos`); no recibe recursos del
ACPI ni de UEFI ([E-423](../errores/E-423.md)).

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
- Bay Trail, Cherry Trail y Broadwell:
  - El núcleo solo ofrece memoria de DMA baja de 4 GiB y este DSP alcanza 2 GiB:
    en un equipo con más, abrir un flujo puede contestar `NoSoportado` con la
    dirección que tocó.
  - No se enciende el reloj maestro de la plataforma (del PMC): los códecs que
    sacan su reloj del de bit (Realtek) no lo necesitan; uno que lo pida puede
    quedar mudo.
  - Bay Trail CR se reconoce solo por sus interrupciones, sin preguntar al PMC.
  - Sin detección de clavija desde el DSP ni su interrupción.
- El firmware SOF de Intel y sus topologías (paquete `sof-firmware`) no están en
  la máquina de César.
- Por el DSP solo muestras de 16 o 32 bits.

## Pruebas
No tiene. Sin compilar ni probar.
