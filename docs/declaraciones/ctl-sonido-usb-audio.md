---
id: ctl-sonido-usb-audio
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/usb-audio
depende_de: [biblioteca, controlador, usb-midi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-usb-audio

Módulo de la familia `sonido` para los aparatos USB Audio 1.0, 2.0, 3.0 y 4.0
(clase 0x01, subclase 0x01): altavoces, audífonos, diademas, micrófonos,
interfaces de audio, cámaras con micrófono. Lo usa [sonido](sonido.md); el MIDI
de la misma función lo maneja [usb-midi](usb-midi.md). Investigación:
[I-113](../investigacion/externa/I-113.md).

## Qué hace y qué promete
- **Descriptores** (`modelo.rs`; 4.0 en `v4.rs`, pidiéndolos uno a uno).
- **Puntos** (`grafo.rs`, `armado.rs`): un punto por cada camino entre un terminal
  USB y un altavoz, conector o micrófono, con sus modos (canales, frecuencias y
  profundidades que caben en el punto isócrono). El audio comprimido (IEC 61937)
  es un punto aparte sin atenuación. Presencia por el sensor del conector (2.0 en
  adelante); sin sensor, conectado.
- **Relojes y pedidos** (`control.rs`): selector y multiplicador de reloj,
  validez, rangos; en 1.0 la frecuencia del punto.
- **Mandos** (`mezclador.rs`): volumen y silencio de las unidades de funciones,
  nunca ganancia en una salida y con 60 dB de recorrido como mucho; selectores
  hacia la ruta; cruces del mezclador abiertos si estaban en silencio; las demás
  unidades a 0 dB. Sin volumen propio lo aplica el servicio.
- **Isócronas** (`flujo.rs`): 5 transferencias de 4 ms; síncronas, adaptativas y
  asíncronas, con retroalimentación explícita o implícita (con una captura propia
  si nadie captura). Sin datos a tiempo pone silencio y cuenta el vacío.
- **Errores**: despeja un punto rechazado; tras fallos seguidos da el flujo por
  averiado con la causa. Flujos con el mismo reloj van a la misma frecuencia.
- **Energía**: suspende y reanuda con sus flujos, volúmenes, dominios de
  alimentación y relojes; sin flujos ni puertos MIDI suspende el aparato. Los
  botones de una diadema los lee la clase HID, no este módulo.
- **Particularidades por modelo** (`rarezas.rs`).

## Se toca libremente
Los textos, la latencia (transferencias en vuelo), las colas y la tabla de
`rarezas.rs`.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- El ritmo: la cuenta de cuadros por paquete es en 16.16 y la retroalimentación
  se acepta solo a un octavo del nominal.
- La alternativa se pone después de fijar el reloj (2.0 en adelante) y antes de la
  frecuencia del punto (1.0).
- El tope de volumen de las salidas es 0 dB.

### Lo que falta
- **Probar con aparatos reales**: nada de este módulo se ha probado.
- **DSD nativo**: el contrato de la familia solo lleva PCM; DoP pasa como PCM con
  el volumen en 100.
- **Audio comprimido**: el punto IEC 61937 se ofrece; ningún programa lo arma
  todavía.
- **Mandos de mezcladora de fabricante** (Scarlett y otros), tonos, ecualizador,
  efectos, procesos y unidades de extensión: se pasa a través de ellos.
- **4.0**: un aparato con configuración 2.0 se usa en 2.0 (no se manda
  `SWITCH_FUNCTION`); sin órdenes `NEXT`/`COMMIT`; los formatos con protocolos
  auxiliares o canal de control no se usan.
- **3.0**: los perfiles básicos (BADD) sin descriptores completos no se toman.

## Pruebas
Ninguna.
