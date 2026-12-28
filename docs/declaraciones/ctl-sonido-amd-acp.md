---
id: ctl-sonido-amd-acp
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/amd-acp
depende_de: [biblioteca, controlador, soundwire, sof, codecs-soc]
decisiones: [D-011, D-021, D-029, D-035]
errores: [E-396]
zonas_protegidas:
  - ruta: usuario/controladores/sonido/amd-acp/src/acp.rs#encender
    huella: ""
    motivo: "Orden de encendido: dominio (PGFSM) y esperar su estado, ACP_CONTROL, reinicio con sus dos esperas, reloj, y el bus maestro al final. Antes del reinicio no se toca ningún DMA."
  - ruta: usuario/controladores/sonido/amd-acp/src/anillo.rs#realinear
    huella: ""
    motivo: "Cada arranque reprograma el anillo y el DMA empieza en su principio; lo pendiente se mueve ahí sin cambiar los contadores que ve el servicio."
---

# ctl-sonido-amd-acp

Módulo de la familia `sonido`: el coprocesador de audio de AMD, la función PCI
`1022:15e2` (revisiones 0x00, 0x01, 0x50, 0x60, 0x62, 0x6f, 0x63 y 0x70 a
0x72 por DMA directo; 0x7b y 0x7f por su DSP). Lo usa [sonido](sonido.md). Investigación:
[I-112](../investigacion/externa/I-112.md).

La máquina de César no expone esa función (solo HD Audio y HDMI), así que allí
este módulo no se carga. Nada de él está probado en un aparato.

## Qué hace y qué promete
- **Toma** (`tarjeta.rs`, `chip.rs`): enciende y reinicia el bloque y lee el
  registro de patillas. Se queda con el aparato solo si declara micrófonos PDM o
  I²S, o si declara SoundWire y algún periférico contesta; si no, lo apaga y
  dice el valor leído.
- **Micrófonos PDM**: dos canales, 48 kHz, 32 bits, anillo en memoria del
  sistema.
- **I²S** (`enlace.rs`, `codecs.rs`): enlaces SP, BT y HS, dos canales, 16, 24 o
  32 bits. Donde el ACP pone los relojes, 8 a 192 kHz en los divisores enteros;
  en Raven y Renoir los pone el códec (48 y 96 kHz). El enlace de cada códec sale
  de su identificador de ACPI. Con un amplificador unido hay un punto
  «altavoces».
- **SoundWire** (`sdw.rs`, 6.3 y 7.x): el maestro y el bus son
  `controladores-comun/soundwire`. Aquí van los terminales, el DMA de cada
  puerto y los periféricos como hijos; 48 kHz. Un enlace sin periféricos se deja
  como estaba. Un periférico que solo es amplificador da el punto «altavoces».
  Los códecs SoundWire sin módulo propio los maneja con
  [codecs-soc](codecs-soc.md) (`codec_incluido`).
  Su calibración de las variables UEFI llega ya leída del servicio
  (`Contexto::datos`), sin el recurso ([E-423](../errores/E-423.md)).
- **DSP en 7.B y 7.F** (`dsp.rs`, `tarjeta_dsp.rs`): firmware SOF
  (`amd/sof`, `amd/sof-tplg`), IPC 3 y la biblioteca [sof](sof.md); solo los
  micrófonos digitales (ACPDMIC), periodos de 10 ms, posición por el buzón,
  suspensión y recuperación cargando el firmware otra vez.
- **Flujos** (`anillo.rs`): posición por el contador de 64 bits del DMA, sin
  interrupciones; vacíos contados, lo ya sonado vuelve a cero, y un DMA que no
  avanza en 500 ms queda averiado con sus registros. Dos caminos que comparten
  bloque de DMA no abren a la vez.
- **Energía**: al dormir para flujos y relojes de SoundWire y apaga el bloque; al
  despertar lo enciende siempre de cero y vuelve a enumerar. Con ahorro y sin
  flujos ni SoundWire, el bloque queda apagado.
- **Al soltarlo** para el DMA, apaga el bus maestro y el bloque antes de soltar
  la memoria.

## Se toca libremente
Las tablas de identificadores (`codecs.rs`, amplificadores de `sdw.rs`), con su
fuente en I-112.

## No tocar sin revisar
Las zonas protegidas de arriba. Además, las tablas de traducción: el grupo 1
(I²S y PDM) usa los primeros 0x400 bytes de los registros de trabajo y SoundWire
los de detrás; no deben pisarse.

## Dónde tener más cuidado
- Los registros repetidos por grupo de traducción salen de la regla del primero
  ([E-396](../errores/E-396.md)).
- El registro de patillas no significa lo mismo en cada generación
  (`Declarado::leer`).
- En 6.3 y 7.x el segundo maestro SoundWire usa los mismos bloques de DMA que
  los enlaces I²S.

## Lo que falta
| Falta | Qué contesta el código |
| --- | --- |
| Altavoces y clavija en 0x7b y 0x7f: van por SoundWire y el maestro de esa generación no tiene descripción publicada | solo micrófonos; lo dice el diario |
| 0x7d y 0x7e: sin descripción publicada | `no_soportado` al tomarlo, con la revisión |
| Equipos cuyo firmware del DSP viene firmado por la máquina (`acp-sof-signed-firmware-image`) | el procesador de seguridad rechaza el firmware y se muestra |
| Por el DSP, reproducción, I²S y SoundWire, y topologías partidas por función | se ofrecen solo los micrófonos |
| ACP 2.x de Stoney: vive dentro de la gráfica y no es una función PCI | no se carga |
| Activación por voz: sin DSP no hay fuente | no se ofrece |
| Preguntar al ACPI (`_WOV`, propiedades de la función, enlaces SoundWire cableados) y al DMI: un módulo no recibe el nodo ACPI de una función PCI | se decide por las patillas y probando los dos enlaces; en Renoir los micrófonos se ofrecen con cualquier valor distinto de 0 |
| Detectar si hay micrófono PDM conectado | punto fijo |
| Cuatro y seis micrófonos PDM; ganancia ajustable | dos canales, ganancia 3 |
| Avisar a un códec SoundWire de que se volvió a enumerar fuera del despertar | fallo mostrado por el servicio |
| Interrupciones del ACP y despertar desde SoundWire | se sondea |
| 44,1 y 88,2 kHz | no se anuncian |

## Pruebas
Ninguna automática; hace falta un equipo con ACP. Sin compilar.
