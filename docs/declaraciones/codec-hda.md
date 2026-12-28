---
id: codec-hda
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/codec-hda
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-029, D-035, D-045, D-061]
errores: [E-186, E-187, E-188]
zonas_protegidas:
  - ruta: usuario/controladores-comun/codec-hda/src/ruta.rs#aplicar_volumen
    huella: ""
    motivo: "Tope de volumen: el amplificador que lleva el volumen nunca pasa de 0 dB (el valor crudo máximo es el desplazamiento del amplificador) y los demás van a 0 dB. Subir el tope deja pasar ganancia positiva a los audífonos y altavoces de César."
---

# codec-hda

Biblioteca con el códec genérico de HD Audio (`CodecGenerico`, un
`CodecSonido`): lee el grafo de widgets de cualquier códec, arma salidas y
entradas y aplica arreglos por modelo. La usan
[ctl-sonido-hda](ctl-sonido-hda.md) (para los códecs sin módulo) y los módulos
de códec de cada fabricante ([sonido](sonido.md), «Cómo se agrega»).
Investigación: [I-029](../investigacion/externa/I-029.md),
[I-074](../investigacion/externa/I-074.md), [I-110](../investigacion/externa/I-110.md).

## Qué hace y qué promete
- **Recorrido** (`codec.rs`): vendedor, revisión, grupos de función; el grupo de
  audio se pone en D0; por cada widget sus capacidades, conexiones (con rangos),
  amplificadores, PCM y formatos, y configuración de los pines. Un verbo sin
  respuesta se anota y se sigue.
- **Salidas** (`ruta.rs`): cada pin con conexión y dispositivo de salida (o
  HDMI/DP) recibe una ruta hasta un conversor (profundidad máxima 8; primero los
  sin usar). Nombre por dispositivo, color y ubicación.
- **Entradas**: cada pin de entrada al que llegue un conversor; en un mezclador
  de la ruta se silencian las entradas ajenas ([E-188](../errores/E-188.md)).
- **Presencia**: `GET_PIN_SENSE` (con disparo si el pin lo pide); la presencia es
  el bit 31 y sin él no se lee nada más ([E-186](../errores/E-186.md)). En
  HDMI/DP hace falta además el ELD: un códec estándar lo anuncia con el bit 30;
  los de AMD no usan ese bit ni ese ELD ([E-187](../errores/E-187.md)). Los pines
  que pueden avisar quedan armados por respuesta no solicitada.
- **Volumen** (`ruta.rs#aplicar_volumen`): sobre el amplificador de la ruta con
  más pasos (a igualdad, el más cercano al conversor); 100 es 0 dB; los demás a
  0 dB. El silencio va en el del pin si puede; si no, en el del volumen. La
  captura usa todo el recorrido y arranca en 0 dB.
- **Enganche al flujo**: pone etiqueta y formato en el conversor y comprueba por
  lectura que quedaron.
- **HDMI/DP** (`hdmi.rs` estándar, `amd.rs` los de AMD): de un estándar lee el
  ELD y manda el infoframe de audio, la cuenta de canales y las ranuras. De uno
  de AMD lee por sus verbos altavoces, descriptores, monitor y retraso, y fija
  canales, ranuras, rampa y asignación; el infoframe lo arma la gráfica. Con
  presencia y sin descriptores supone PCM estéreo a 32, 44,1 y 48 kHz y 16 bits,
  y lo dice. La gráfica la enciende [video](video.md); las de Intel, además, le avisan
  a [sonido](sonido.md) y le dan la corriente del códec por la puerta de la gráfica.
- **Arreglos** (`arreglos.rs`): tabla `Arreglo` por códec (con máscara) y equipo
  (subsistema del códec, subsistema del controlador o fabricante): pines,
  verbos, coeficientes (máscara 0xffff: escribir sin leer), GPIO y conversores.
  Se aplican al armar y al reanudar.
- **Modelos** (`modelos.rs`): la tabla de equipos de un módulo, por subsistema o
  por fabricante y pines, con sus arreglos y sus rasgos (LED de silencio y de
  micrófono, diadema, amplificador suelto).
- **Perfil** (`perfil.rs`): `CodecFabricante` pone sobre el genérico lo propio de
  un fabricante: al arrancar, antes de reanudar, al dormir, al enchufar, al
  abrir y soltar un flujo, lo que se mira por fuera de los pines, puntos
  corregidos y volumen que no lleva el códec. `armar` junta tabla y perfil, y
  `PerfilEapd` sirve a los que solo piden EAPD.
- **Varios monitores por puerto** (MST, códecs de Intel y NVIDIA): una salida por
  cada monitor del pin, que se elige antes de medirlo o de sonar; comparten
  conversores como cualquier otra salida.
- **Reanudar**: vuelve a D0, exige el mismo vendedor, repite avisos, rutas
  preparadas y arreglos, y vuelve a medir.
- **Ahorro de energía**: solo si el grupo de audio declara EPSS y D3 (parámetro
  0x0f): los conversores analógicos sin flujo que admiten D3 van a D3 y vuelven a
  D0 (esperando el estado real, hasta 100 ms) antes de abrir uno. Los pines, sus
  amplificadores, el grupo y los conversores digitales no se tocan. Sin EPSS
  contesta que no está soportado y no escribe nada.

## Se toca libremente
Los nombres de los pines, los textos, los plazos y las tablas de arreglos (cada
dato con su fuente).

## No tocar sin revisar
`ruta.rs#aplicar_volumen`: el tope de 0 dB.

## Dónde tener más cuidado
- Un verbo lento frena al servicio entero (un solo hilo).
- Separado como biblioteca no está probado en la máquina real.
- El ahorro de energía no está probado: falta saber si el Realtek de la máquina
  de César declara EPSS y si al volver de D3 suena sin chasquido.

### Lo que falta
- Ahorro de energía del grupo de función, de los pines y de los conversores
  digitales: siguen en D0.
- Audio de alta velocidad (HBR) y formatos comprimidos por HDMI o S/PDIF.
- Cambio de función de un conector a pedido y detección de impedancia.
- MST: dos monitores que comparten conversor no suenan a la vez.
- El grupo de función de módem.

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`.
