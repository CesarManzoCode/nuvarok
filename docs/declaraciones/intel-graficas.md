---
id: intel-graficas
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/intel-graficas
depende_de: [biblioteca, controlador, intel-pantalla, pantalla]
decisiones: [D-011, D-035, D-061]
errores: [E-422]
zonas_protegidas: []
---

# intel-graficas

Lo común de las gráficas Intel de gen 9 a Xe3: memoria, pantalla, energía, motores, video y el
controlador de la familia [video](video.md). Cada módulo ([gen9](ctl-video-intel-gen9.md),
[xe](ctl-video-intel-xe.md)) pone su chip y su `Plataforma` (PLL, PHY y niveles). El VBT, el
OpRegion, el GMBUS y el AUX son de [intel-pantalla](intel-pantalla.md). Investigación:
[I-090](../investigacion/externa/I-090.md); los motores, [I-125](../investigacion/externa/I-125.md);
el video, [I-126](../investigacion/externa/I-126.md) y, al codificar,
[I-131](../investigacion/externa/I-131.md). No se ha probado en ninguna gráfica.

## Qué hace y qué promete

- **Memoria.** GGTT (lo que puso el firmware no se toca), PPGTT de 48 bits con el formato de cada
  generación, memoria del sistema o LMEM por el BAR 2 (desde DG2, en páginas de 64 KiB). PAT y MOCS
  propios, con lo compartido sin caché. `importar` usa memoria de otra gráfica: las integradas la
  muestran; una tarjeta solo la copia (`mostrable`).
- **Arranque de la pantalla.** Lee lo que dejó el firmware (modo, enlace, planos, reparto del DBuf)
  y apaga PSR, PSR2 y Panel Replay si venían encendidos.
- **Pantallas y planos.** Hasta 4 (las tuberías que haya); primario, superpuestos, puntero y
  escalador de tubería. Un cambio se valida entero; si falla al ponerlo se vuelve a lo anterior.
- **DBuf y marcas de agua.** Todos los niveles de ahorro de la memoria, la de transición y la de
  SAGV; el DBuf se reparte entre tuberías y planos.
- **Salidas.** HDMI/DVI (hasta lo que dé TMDS, con scrambling) y DisplayPort/eDP con entrenamiento:
  8b/10b hasta HBR3; 128b/132b (UHBR 10, 13,5 y 20, `dp2.rs`) donde la plataforma dé velocidades;
  DSC con FEC (`dsc.rs`) cuando el modo no cabe sin comprimir; MST (varios monitores detrás de un
  concentrador, cada uno es un conector desde el 64; FEC no se combina); HDMI 2.1 FRL a través de un
  convertidor de DisplayPort (`pcon.rs`).
- **Color.** 8 o 10 bits, matriz (CSC), gama de 1024 entradas, HDR (curva, colorimetría y
  metadatos por InfoFrame o SDP; por HDMI desde Gemini Lake).
- **Frecuencia variable** por DisplayPort y eDP desde Tiger Lake (no con MST).
- **Autorrefresco** (PSR, PSR2 en el panel, Panel Replay desde Meteor Lake) solo con el perfil de
  ahorro y una imagen que no sea la del núcleo.
- **Avisos.** Interrupciones de blanqueo (`Vsync`) y de conexión; si no hay vector, se sondea.
  Sonido: ELD y aviso al códec HDA; a [sonido](sonido.md) le da, por la puerta del sonido de
  [video](video.md), la conexión y el ELD de cada salida, el pozo del audio, el reloj de pantalla
  y el despertar del códec ([I-134](../investigacion/externa/I-134.md); 2026-12-28, sin compilar
  ni probar).
- **Energía.** DMC cargado (sin estados DC), CDCLK repuesto al despertar, pozos según lo encendido,
  brillo del panel, suspender y reanudar. Hasta DG1, RC6 y frecuencia por registros; desde DG2 los
  lleva el GuC (SLPC y su reposo), y `fijar_perfil` se lo pide. Una tarjeta guarda su memoria antes
  de dormir: los búferes, con el motor de copias; el resto, con el procesador.
- **Motores** (`motor.rs`). Copias, dibujo, cómputo y video: hasta DG1 por execlists; desde DG2 por
  el GuC (`guc.rs`: carga, ADS, canal CT, contextos, avisos), uno por GT (desde Meteor Lake el video
  va en el suyo). Un contexto del módulo por motor y los de cada cliente, con su espacio y sus órdenes
  sin privilegio. Un solo trabajo en vuelo entre todos los motores. El que se cuelga falla: se quita
  su contexto (y se reinicia su motor, reteniendo antes el SFC si lo tenía: `candado_sfc.rs`); si no basta, se reinicia el GT y los contextos vuelven sin
  estrenar. Remedios del hardware en `remedios.rs`.
- **HuC.** Lo autentica el GuC de su GT (de Meteor Lake en adelante); en una DG2 lo carga el GSC
  (`gsc.rs`) cuando se pide con `Copias::asegurar_huc`. Si falta, solo se avisa.
- **2D.** Llenar y copiar con el motor de copias (XY_COLOR_BLT hasta DG1, XY_FAST_COLOR_BLT desde
  DG2); mezclar, escalar, convertir y los píxeles de 64 bits, con las unidades de cálculo.
- **Dibujo.** `dibujar` traduce un `Cuadro` a tres pasadas de cómputo por tandas de 1024 triángulos
  (`dibujo.rs`): GPGPU_WALKER hasta gen 12, COMPUTE_WALKER desde DG2. Color, textura, textura con
  alfa, mezclas, profundidad (D32F lineal), descarte, ventana y recorte. Los sombreadores están en
  `sombreadores/`: fuente GLSL, binario por generación y `generar.py`, que los rehace.
- **Video** (`codec/`). Decodificar a búferes NV12 o P010: H.264 (cuadros y campos, hasta 4096, 8
  bits), HEVC Main y Main 10, VP9 perfiles 0 y 2, VP8 (hasta 4096), MPEG-2, JPEG base (hasta 8192) y,
  desde gen 12, AV1 principal de 8 y 10 bits (hasta 8192). Skylake no tiene HEVC de 10 bits ni VP9;
  Broxton no tiene VP9 de 10 bits; VP8 no está en DG1, DG2 ni en gen 12 salvo Tiger Lake. Cada códec lee las cabeceras de su flujo, decodifica en cuadros propios en
  mosaico y la VEBOX deja el resultado lineal en el búfer pedido. Usa todos los VDBOX (HEVC y VP9,
  y AV1, solo el primero) y la primera VEBOX. Tras dormir una tarjeta, cada códec empieza de nuevo en un
  cuadro clave.
  Codifica con VDEnc, sin el HuC: H.264 perfil principal en todas (64×32 a 4096×2304); HEVC Main y
  Main 10 desde gen 12; VP9 perfiles 0 y 2 en gen 12, DG1, DG2, Meteor, Arrow y Panther Lake; AV1
  principal de 8 y 10 bits desde DG2 (los tres, de 128×128 a 4096×2304). Lados pares, una porción o un
  mosaico por cuadro, cuadros clave a petición y los demás sobre el anterior. HEVC, VP9 y AV1 usan solo
  el primer VDBOX. Cuantizador fijo (10 a 51 en la escala de H.264, también en VP9 y AV1; 26 si no se
  pide) o tasa constante o variable, que lleva el controlador (`tasa.rs`) suponiendo 30 cuadros por
  segundo, porque la interfaz no los dice. El resultado se toma con `tomar_codificado` (hasta 8 sin tomar).
  `operar` con `Convertir` o `Escalar` y un origen NV12 o P010 lo hacen la VEBOX y el SFC (`sfc.rs`,
  gen 9 a 12): a XRGB, ARGB, XBGR o ABGR de 8 bits, de un octavo a ocho veces, lados de 128 a 4096,
  con BT.709 por encima de 576 líneas y BT.601 hasta ahí, de rango limitado.
  Los trabajos de video se esperan antes de volver.
- **Comprobaciones.** «Aceleración» llena, copia y mezcla; «Dibujo» pinta un triángulo; las dos miran
  los píxeles.

## Lo que falta (y qué contesta)

| Parte | Qué pasa hoy |
|---|---|
| Sombreadores propios del programa en `dibujar` (`Sombreado::Propios`) | `NoSoportado` |
| Dibujar con la parte 3D fija (rasterizador, mosaicos, MSAA, compresión) | todo se dibuja con cómputo |
| Más de un trabajo en vuelo; prioridades y desalojo entre clientes | el siguiente espera al anterior |
| Más de un motor de cómputo a la vez (DG2 tiene 4) | todas las rodajas van al primero |
| Firmware del GSC desde Meteor Lake (protección de contenido) | no se carga |
| Lista de registros que un cliente puede tocar en sus órdenes; remedios 3D de estado nulo de gen 9 y los de 0x6210, 0x6604 y 0xe5f4 desde DG2 | el hardware ignora lo que no permite |
| Lo que el GuC copia de un motor colgado, y su registro | no se muestra; el fallo da cabeza y cola |
| Caché en lo que la gráfica comparte con el procesador | todo sin caché: correcto, más lento |
| LMEM por encima de lo que enseña el BAR 2 (sin BAR grande) | no se reparte |
| Codificar HEVC y VP9 en gen 11 (los costes los calcula el HuC) y en gen 9 (motor 3D); VP9 en Lunar Lake y Battlemage | no están en `codecs`; `NoSoportado` |
| Ajustar las probabilidades de VP9 a lo codificado (lo hace el HuC) | cada cuadro parte de las de la norma: pesa más |
| Codificar por encima de 4096×2304, 4:4:4, 12 bits; CDEF y restauración al codificar AV1 | `NoSoportado`; los filtros van apagados |
| Control de tasa con el programa del HuC; cuadros B, varias porciones, mosaicos o referencias, zonas | la tasa la lleva el controlador; lo demás, `NoSoportado` |
| Decodificar VC-1 y MPEG-4 | no están en `codecs`; `NoSoportado` |
| AV1: grano de película | se decodifica sin aplicarlo |
| AV1: superresolución, baldosas a gran escala, perfiles alto y profesional, 12 bits y sin color | `NoSoportado` |
| HEVC de 12 bits y los perfiles de rango (4:2:2, 4:4:4) | `NoSoportado` |
| H.264: FMO, partición de datos, recorte que empieza fuera de la esquina | `NoSoportado` |
| MPEG-2 entrelazado por campos y MPEG-1; JPEG progresivo, aritmético o de 12 bits | `NoSoportado` |
| Desentrelazar (la interfaz de video no tiene la operación) | un video por campos queda con los dos entretejidos |
| Convertir video a RGB desde DG2; a RGB de 10 bits; elegir matriz y rango de color | `NoSoportado`; la matriz sale del alto |
| Video en gen 4 a 8 | sin `codecs` |
| HDMI 2.1 FRL propio de la gráfica; VRR y YCbCr por HDMI | TMDS; `NoSoportado` |
| DSC: YCbCr, más de 2 compresores por tubería, tuberías unidas, con MST o con 128b/132b | `NoSoportado` (RGB, SST, cortes 1, 2 o 4) |
| 128b/132b con MST | el concentrador se maneja en 8b/10b |
| MST: un concentrador que el firmware dejó encendido como un solo flujo | un conector hasta que se apaga o se desenchufa |
| MST: I²C con los monitores de detrás | solo su EDID |
| Flujos MST o UHBR que dejó encendidos el firmware | se reentrenan en el primer cambio |
| SSC en los PHY C10 y C20 | reloj sin ensanchar |
| Excepciones de Alder Lake P (FEC y DSC) | sin aplicar |
| Gestor de conexiones de Thunderbolt: el túnel lo tiene que haber hecho otro | sin túnel, el puerto no tiene nada |
| Cambios con aviso o inmediatos (`ConAviso`, `Inmediato`) | `NoSoportado` |
| FBC, estados DC | apagados |
| Girar y escalar planos | `NoSoportado` |
| MIPI DSI | sus puertos no se manejan |
| Audio en Gemini Lake con CDCLK por debajo de 192 MHz (no se cambia el reloj por él) | error al pedir la corriente, con la causa |
| Temperaturas, ventiladores y consumo | `medidas` solo da relojes |
| Entradas de solo lectura en gen11 y gen12 (el hardware falla con ellas) | el mapa queda con escritura |

## Se toca libremente
Los textos, los plazos y los tamaños de anillo y de lote.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
- El orden de encendido y apagado de `salidas.rs` (enlace, FEC, compresor, tabla de ranuras de MST o
  128b/132b, transcodificador, ACT) es el del manual: cambiarlo deja el monitor negro.
- En MST el primer flujo del puerto es el maestro (lleva el enlace): se apaga el último.
- El motor de copias se crea después de `firmware::leer`: antes no están apartados en la GGTT los
  sitios de lo que se ve, y pisarlos deja la pantalla con basura.
- Ningún búfer se suelta sin `terminar`: el motor escribiría en memoria ya repartida.
- La imagen de contexto (`contexto.rs`) lleva registros en posiciones fijas que cambian por
  generación: el índice de `CTX_*` sale del orden de las tablas.
- Los parámetros de los sombreadores (`motor::pedido`, `dibujo::preparar`) van en el orden de sus
  estructuras GLSL (`componer.comp`, `dibujo.glsl`): se cambian juntos y se regeneran los binarios.
- El código del taller de un cliente está en su espacio y puede cambiarlo: se vuelve a poner antes de
  cada uso.
- Un número de contexto del GuC solo se reutiliza después de su aviso de baja.
- Los búferes del video van en el espacio del módulo (su dirección de la GGTT): se quitan de él antes
  de soltarlos (`Mesa::soltar`).
- VP9 recoge al empezar un cuadro lo que HCP adaptó en el anterior: un fallo a medias deja
  probabilidades viejas hasta el siguiente cuadro clave.

- Al codificar, el largo y los bits de cada orden cambian por generación y los `tablas.rs` salen de un
  programa: no se retocan a mano ni se dan por buenos para otra ([E-422](../errores/E-422.md)).
- La cabecera sin comprimir de VP9 y los bits que `HCP_VP9_PIC_STATE` señala se cambian juntos: el PAK
  escribe encima.

## Pruebas
No tiene pruebas automáticas.
