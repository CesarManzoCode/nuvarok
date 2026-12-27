---
id: ctl-video-intel-gen4
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/intel-gen4
depende_de: [biblioteca, controlador, pantalla, intel-pantalla, video-flujo, video]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045, D-052, D-061]
errores: []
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
| `pantalla/` | conectores, relojes (`pll`), modos (`modeset`, `pch`), planos, panel, DisplayPort (`dp`, `mst`), SDVO, sonido por el cable, ahorros del firmware |
| `motor/` | anillos (gen 4 a 7), execlists (gen 8), espacios propios, copias, energía, reinicio |
| `codec/` | decodificación por la unidad MFX |
| `controlador_video` | lo que ve el servicio `video` |

### Pantalla
- Toma lo que el firmware dejó encendido sin apagarlo; al soltarse vuelve a esa imagen.
- Salidas: LVDS, eDP, DisplayPort (con MST en Haswell y Broadwell), HDMI, DVI, VGA y
  codificadores SDVO.
- Cambia modos en las tres arquitecturas de pantalla: la de gen 4 (y Atom), la del PCH
  con FDI (Ironlake a Ivy Bridge) y la de puertos digitales (Haswell y Broadwell).
- Plano principal, puntero, un plano superpuesto (de G45 en adelante; con escala hasta
  Ivy Bridge), gama, ajustador de panel.
- Panel con su secuencia de encendido y brillo; EDID por GMBUS o AUX; conexión en
  caliente mirando cada medio segundo; sonido y paquetes por HDMI y DisplayPort.
- Apaga el FBC y el PSR que deje el firmware: no hay aviso de qué parte de la imagen
  cambió, así que no se pueden mantener.

### Motores
- Dibujo, copias (gen 6 en adelante) y video (G45 en adelante). Cada trabajo es un lote;
  termina cuando el motor escribe su número.
- Espacios propios por cliente desde gen 6; contextos; suspender y reanudar.
- Operaciones 2D del servicio: llenar, copiar y convertir entre XRGB y ARGB.
- Un motor que deja de avanzar se reinicia y sus trabajos fallan (menos en el i965,
  cuyo reinicio se lleva la pantalla).
- RC6 y frecuencias con turbo desde gen 6; perfiles de energía y medidas.

### Video (`codec/`)

| Gráfica | Decodifica |
|---|---|
| Ivy Bridge, Valleyview, Haswell (revisión B0 o posterior) | MPEG-2 |
| Broadwell, Cherryview | MPEG-2 y H.264 (formato corto) |

Cada sesión guarda sus imágenes en mosaico Y; al terminar un cuadro el motor de copia lo
deja lineal en el búfer NV12 del cliente. `decodificar` espera a la unidad de video antes
de devolver el número del trabajo de la copia.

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
- `video-flujo` (cabeceras de H.264) es una biblioteca aparte: sin ella el módulo no
  compila.

**Video**
- Codificar (cualquier norma): «codificar video».
- H.264 en gen 4 a 7,5 y MPEG-2 en G45, Ironlake y Sandy Bridge: «decodificar … en esta
  gráfica». En Sandy Bridge e Ivy Bridge H.264 pide el formato largo (leer cada rebanada
  y armar las listas de referencia).
- VC-1, VP8 y JPEG: «decodificar … en esta gráfica».
- H.264 por campos, con grupos de rebanadas, 4:2:2, 4:4:4 o 10 bits: «no soportado: …».
- En H.264 la salida es la filtrada aunque ninguna rebanada filtre: hay que mirarlo en
  la máquina.

**Dibujo**
- Mezclar, escalar y rotar con las unidades de dibujo (piden sombreadores): «mezclar y
  escalar: hacen falta las unidades de dibujo».
- Operar en 2D con imágenes YUV: «operar en 2D con imágenes de video (YUV)».
- Trabajos de programas antes de gen 6: «un espacio propio para cada programa: esta
  generación solo tiene la GGTT».

**Pantalla**
- Cambiar el reloj de píxel en Valleyview y Cherryview (los divisores del DPIO no están en
  el manual público): se conserva el del firmware y lo demás contesta «cambiar el reloj de
  píxel en Valleyview y Cherryview».
- SDVO detrás del PCH: «cambiar el modo de un SDVO detrás del PCH».
- Más de un plano superpuesto, girarlo o mezclarlo; en el i965 ninguno.
- Frecuencia variable, matriz de color, modos entrelazados, curvas de gama que no sean de
  256 entradas: su texto en cada caso.
- MST: el sonido de un monitor detrás de un concentrador no se elige y no se habla I²C
  con él («hablar por I²C con un monitor detrás de un concentrador MST»).
- No hay interrupciones de pantalla: sin aviso de refresco vertical (`vsync` en falso).
- FBC y PSR: se apagan, no se usan.

**Energía**
- Ironlake sin RC6 ni turbo; Sandy Bridge e Ivy Bridge sin RC6p ni RC6pp, sin la tabla de
  frecuencias del anillo que se pide al firmware y sin el arreglo de voltajes de RC6.
- En Cherryview la frecuencia máxima sale de la mínima de los fusibles de unidades.
- Los arreglos de contexto de Broadwell (lotes por contexto) y los de la unidad gráfica
  no se aplican.

## Pruebas
No tiene. El módulo se comprueba solo desde el servicio: BIOS, pantalla, motores (cada
uno escribe su marca), aceleración (llenar y copiar y leerlo de vuelta).
