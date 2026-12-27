---
id: intel-graficas
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/intel-graficas
depende_de: [biblioteca, controlador, intel-pantalla, pantalla]
decisiones: [D-011, D-035, D-061]
errores: []
zonas_protegidas: []
---

# intel-graficas

Lo común de las gráficas Intel de gen 9 a Xe3: memoria, pantalla, energía, motor de copias y el
controlador de la familia [video](video.md). Cada módulo ([gen9](ctl-video-intel-gen9.md),
[xe](ctl-video-intel-xe.md)) pone su chip y su `Plataforma` (PLL, PHY y niveles). El VBT, el
OpRegion, el GMBUS y el AUX son de [intel-pantalla](intel-pantalla.md). Investigación:
[I-090](../investigacion/externa/I-090.md). No se ha probado en ninguna gráfica.

## Qué hace y qué promete

- **Memoria.** GGTT (lo que puso el firmware no se toca), memoria del sistema o LMEM por el BAR 2.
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
  Sonido: ELD y aviso al códec HDA.
- **Energía.** DMC cargado (sin estados DC), CDCLK repuesto al despertar, pozos según lo encendido,
  brillo del panel, RC6 (antes de DG2), frecuencias y perfil por RPS, suspender y reanudar.
- **Copias** (gen 9 a 12, también DG1). Motor BCS por execlists: llenar y copiar entre superficies
  de 16 o 32 bits; espacios de cliente (PPGTT de 48 bits) con órdenes de copia propias, sin
  privilegio; un trabajo en vuelo; el que se cuelga falla y el motor se reinicia. Comprobación
  propia en «Aceleración».

## Lo que falta (y qué contesta)

| Parte | Qué pasa hoy |
|---|---|
| GuC y HuC (su firmware y la comunicación); sin ellos no hay motores desde DG2 | sin `operaciones` ni `motores`; `NoSoportado` |
| Dibujo con las unidades de cómputo o 3D (`dibujar`), motores de render y cómputo | `NoSoportado` |
| Decodificar y codificar (VDBOX, VEBOX) | sin `codecs`; `NoSoportado` |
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
| Girar y escalar planos, mezclar, escalar y convertir en 2D | `NoSoportado` |
| MIPI DSI | sus puertos no se manejan |
| Temperaturas, ventiladores y consumo | `medidas` solo da relojes |
| Entradas de solo lectura en gen11 y gen12 (el hardware falla con ellas) | el mapa queda con escritura |
| Memoria de la tarjeta (DG1) tras S3 | los búferes vuelven sin contenido y no se avisa como perdidos |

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
- La imagen de contexto (`motor.rs`) lleva registros en posiciones fijas que cambian por
  generación: el índice de `CTX_*` sale del orden de las tablas.
- Gen 8 usa otra imagen de contexto y gen 12.55 otro envío: no basta ampliar `motor::hay`.

## Pruebas
No tiene pruebas automáticas.
