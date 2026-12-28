---
id: ctl-video-intel-gen4
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/intel-gen4
depende_de: [biblioteca, controlador, pantalla, intel-pantalla, video-flujo, video]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045, D-052, D-061]
errores: [E-371]
zonas_protegidas:
  - ruta: usuario/controladores/video/intel-gen4/src/memoria.rs#Ggtt
    huella: ""
    motivo: "La tabla global de páginas lleva también la imagen que dejó el firmware: una entrada mal puesta deja la pantalla sin imagen o a la gráfica escribiendo en memoria ajena."
  - ruta: usuario/controladores/video/intel-gen4/src/pantalla/modeset.rs
    huella: ""
    motivo: "El orden de encendido y apagado de tuberías, relojes y puertos es el de los manuales; cambiarlo puede colgar la tubería o el enlace."
  - ruta: usuario/controladores/video/intel-gen4/src/pantalla/panel.rs
    huella: ""
    motivo: "La secuencia de encendido del panel y sus esperas protegen el hardware del panel."
---

# ctl-video-intel-gen4

Módulo de las gráficas integradas Intel de generación 4 a 8 para la familia
[video](video.md): G965 y G45, Ironlake, Sandy Bridge, Ivy Bridge, Haswell, Broadwell,
Bay Trail (Valleyview) y Cherry Trail/Braswell (Cherryview). Investigación:
[I-089](../investigacion/externa/I-089.md). Lo que comparte con las gráficas más nuevas
de Intel está en [intel-pantalla](intel-pantalla.md).

## Qué hace y qué promete

### Orden del código (`src/`)

| Archivo o carpeta | Qué hace |
|---|---|
| `chip` | plataforma, generación, dónde caen sus registros |
| `mmio`, `memoria` | registros del BAR 0; GGTT y búferes |
| `pantalla/` | conectores, relojes (`pll`, `dpio`), modos (`modeset`, `pch`, `tiempos`), planos, color, panel (`panel`, `dsi`, `psr`), DisplayPort (`dp`, `mst`), SDVO, sonido por el cable, ahorros del firmware |
| `motor/` | anillos (gen 4 a 7), execlists (gen 8), espacios propios, copias, dibujo (`dibujo/`: estado 3D y sombreadores), energía (`energia`, `ilk`), reinicio |
| `codec/` | decodificación y codificación por la unidad MFX |
| `controlador_video` | lo que ve el servicio `video` |

### Pantalla
- Toma lo que el firmware dejó encendido sin apagarlo; al soltarse vuelve a esa imagen.
- Salidas: LVDS, eDP, DisplayPort (con MST en Haswell y Broadwell), HDMI, DVI, VGA,
  codificadores SDVO (también detrás del PCH) y paneles MIPI DSI en modo de video
  (Valleyview y Cherryview).
- Cambia modos, progresivos y entrelazados, en las tres arquitecturas de pantalla: la de
  gen 4 y Atom (con los divisores del PHY DPIO en Valleyview y Cherryview), la del PCH con
  FDI (Ironlake a Ivy Bridge) y la de puertos digitales (Haswell y Broadwell).
- Plano principal, puntero, un plano superpuesto (de G45 en adelante; con escala hasta
  Ivy Bridge), gama, matriz de color (de Ironlake en adelante y en Atom), ajustador de
  panel.
- Panel con su secuencia de encendido y brillo; autorrefresco (PSR) del panel eDP en
  Haswell y Broadwell; EDID por GMBUS o AUX; conexión en caliente mirando cada medio
  segundo; sonido y paquetes por HDMI y DisplayPort.
- En Haswell y Broadwell el códec va en el pozo de la pantalla: se enciende antes del audio, y la
  puerta del sonido de [video](video.md) da la conexión, el ELD y el reloj de pantalla
  ([I-134](../investigacion/externa/I-134.md); 2026-12-28, sin compilar ni probar).
- Apaga el FBC que deje el firmware.

### Motores
- Dibujo, copias (gen 6 en adelante) y video (G45 en adelante). Cada trabajo es un lote;
  termina cuando el motor escribe su número.
- Espacios propios por cliente desde gen 6; contextos; suspender y reanudar.
- Operaciones 2D: llenar, copiar, mezclar, escalar y convertir formatos, con el motor de
  copia o con las unidades 3D y sombreadores propios de gen 4/5, 6, 7/7,5 y 8 (su fuente y
  la herramienta que los arma van junto a ellos).
- `dibujar` con las mismas unidades: color, textura, mezcla y matriz (con la que también se
  gira).
- Un motor que deja de avanzar se reinicia y sus trabajos fallan (menos en el i965,
  cuyo reinicio se lleva la pantalla).
- Turbo de gen 5 (Ironlake portátil) en adelante y RC6 de gen 6 en adelante; en gen 6 a 8 con caché compartida,
  la tabla de frecuencias del anillo que se da al firmware; perfiles de energía y medidas.

### Video (`codec/`)

| Gráfica | Decodifica | Codifica |
|---|---|---|
| Sandy Bridge | MPEG-2, H.264 (hasta 1920×1152), VC-1 progresivo | H.264 |
| Ivy Bridge, Valleyview, Haswell (revisión B0 o posterior) | MPEG-2, H.264, VC-1, JPEG | H.264 |
| Broadwell, Cherryview | MPEG-2, H.264, VC-1, JPEG, VP8 | H.264 |

- Cada sesión guarda sus imágenes en mosaico Y; al terminar un cuadro el motor de copia lo
  deja lineal en el búfer NV12 del cliente. `decodificar` espera a la unidad de video antes
  de devolver el número del trabajo de la copia.
- H.264: cuadros, pares de campos y macrobloques adaptados (MBAFF).
- VC-1: los tres perfiles, por cuadros, cuadros entrelazados y campos. El avanzado trae sus
  cabeceras en el flujo. El simple y el principal las llevan en el contenedor: el primer
  cuadro, y el primero tras un cambio, va precedido de `00 00 01 0F` y los 4 bytes de
  STRUCT_C (SMPTE ST 421, anexo J).
- Codificar: H.264 de línea base restringida, solo cuadros clave intra, con cuantizador
  fijo; las cabeceras las escribe el módulo.

## Se toca libremente
Los textos, el informe y las comprobaciones.

## No tocar sin revisar
Las tres zonas de arriba.

## Dónde tener más cuidado
- Los datos del VBT, del EDID, del DPCD y de los flujos de video vienen de fuera: nada se
  indexa sin comprobar.
- En gen 8 solo puede haber una lista de ejecución pendiente por motor: los envíos van de
  a uno.
- Los registros del motor gráfico solo se tocan despierto (*forcewake*); en Atom hay uno
  para dibujo y otro para video.
- Todo registro nuevo se coteja antes con su fuente y se anota en I-089.
- Las salidas MST se agregan al final de la lista de conectores y su número no se
  reutiliza.

### Lo que falta
Cada punto dice con qué contesta el módulo.

**Comprobación**
- Nada compilado ni probado en una máquina.
- `video-flujo` (lector de bits y cabeceras) es una biblioteca aparte: sin ella el módulo
  no compila.

**Video**
- H.264 en G45 e Ironlake y MPEG-2 en G45 e Ironlake: ahí la unidad solo lee el flujo, y la
  transformada, la compensación y el filtro van con programas de las unidades de ejecución
  que no están escritos: «decodificar … en esta gráfica».
- H.264 con grupos de rebanadas (la unidad MFX no los admite), rebanadas partidas, 4:2:2,
  4:4:4 o 10 bits: «no soportado: …».
- VC-1 entrelazado en Sandy Bridge (sus órdenes para eso no están cotejadas), mapa de rango
  y resolución variable: «no soportado: …». La reducción de rango del perfil principal se
  decodifica, pero la salida queda con el rango reducido; el posproceso no se hace.
- JPEG progresivo, aritmético, de 12 bits o que no sea 4:2:0 ni gris: «no soportado: …».
- Codificar: cuadros P y B (piden los programas que buscan el movimiento), control de tasa
  («codificar con control de tasa (solo cuantizador fijo)»; además el contrato no da el
  ritmo de cuadros), más de 1920×1088 (un lote) y otras normas.

**Dibujo**
- Girar en `operar`: la operación 2D del contrato no lleva giro; se gira con `dibujar`.
- Operar en 2D con imágenes YUV: «operar en 2D con imágenes de video (YUV)».
- En gen 4 y 5, `dibujar` sin textura, con índices o con profundidad y otra mezcla que la
  premultiplicada: «en gen 4 y 5, …».
- Sombreadores de los programas: «sombreadores propios: el contrato del servicio es para
  otra clase de gráfica». Trabajos de programas antes de gen 6: «un espacio propio para
  cada programa: esta generación solo tiene la GGTT».

**Pantalla**
- FBC: antes de gen 9 pide la imagen en mosaico X (las de los programas son lineales) y un
  búfer comprimido en la memoria robada, que el módulo no puede reservar sin pisar la del
  firmware: se deja apagado.
- DSI en modo de órdenes, sin VBT o a medio describir, pasos de la secuencia por I²C, SPI o
  PMIC y brillo fuera de la gráfica: su texto en cada caso.
- Más de un plano superpuesto, girarlo o mezclarlo; en el i965 ninguno. Matriz de color en
  i965 y G4x. Escalar en un modo entrelazado. Cambiar el escalado sin volver a encender
  antes de Ironlake.
- Frecuencia variable y curvas de gama que no sean de 256 entradas: su texto.
- MST: el sonido de un monitor detrás de un concentrador no se elige y no se habla I²C
  con él («hablar por I²C con un monitor detrás de un concentrador MST»).
- No hay interrupciones de pantalla: sin aviso de refresco vertical (`vsync` en falso).
- El audio LPE de Valleyview y Cherryview (no va por un códec HDA) no está.

**Energía**
- En Cherryview la frecuencia máxima sale de la mínima de los fusibles de unidades.
- En Valleyview y Cherryview, sin RC6 si el firmware no reservó dónde guardar el contexto
  (queda dicho en el informe).
- Ironlake: turbo solo en el portátil. Su RC6 está escrito y apagado de fábrica
  (`RC6_DE_FABRICA` en `motor/ilk.rs`), porque cuelga algunas máquinas.
- En gen 8 no van los arreglos que necesitan un lote por contexto, ni los propios de GT3.

## Pruebas
No tiene. El módulo se comprueba solo desde el servicio: BIOS, pantalla, motores (cada
uno escribe su marca), aceleración (llenar y copiar y leerlo de vuelta).
