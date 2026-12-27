---
id: usb-midi
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/usb-midi
depende_de: [comun, controlador]
decisiones: [D-011, D-021, D-029, D-035]
errores: []
zonas_protegidas: []
---

# usb-midi

Biblioteca de las interfaces MIDIStreaming de USB. La usan
[ctl-sonido-usb-midi](ctl-sonido-usb-midi.md) y
[ctl-sonido-usb-audio](ctl-sonido-usb-audio.md). Investigación:
[I-113](../investigacion/externa/I-113.md).

## Qué hace y qué promete
- `descriptores::alternas`: todas las alternativas de una configuración cruda,
  con los descriptores de clase de cada una y de cada punto.
- `puertos::Midi`: toma las interfaces MIDI de la función y da los puertos.
  MIDI 1.0: uno por cable. MIDI 2.0 (la alternativa preferida): uno por grupo,
  traducido a bytes MIDI 1.0, y uno de UMP tal cual (`PuertoMidi::ump`).
- `flujo`: paquetes de 1.0, ensamblado de bytes (con SysEx y tiempo real) y la
  traducción entre bytes y UMP.
- Se lee del aparato solo con un puerto de entrada abierto. Nada espera: si el
  aparato no toma lo que se manda, `enviar` acepta menos. Lo que no se lee a
  tiempo se pierde, lo más viejo primero.
- Suspender cancela lo encolado y espera; reanudar repone la alternativa.

## Se toca libremente
Las colas, las lecturas en vuelo, los topes y los nombres de los puertos.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Por un puerto UMP solo se mandan paquetes enteros: un trozo se guarda hasta
  completarse.
- Todo descriptor y todo paquete del aparato se toma por no fiable.

### Lo que falta
- Probarlo con aparatos reales.
- Aparatos MIDI con clase de fabricante (Roland, Yamaha y otros): no se toman.
- MIDI 2.0: la negociación de protocolo por mensajes UMP (MIDI-CI, descubrimiento
  de puntos y bloques de función) queda para el programa que abra el puerto UMP.

## Pruebas
Ninguna.
