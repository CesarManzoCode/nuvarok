---
id: pantalla
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/pantalla
depende_de: [biblioteca, controlador, video-edid]
decisiones: [D-011, D-017, D-029, D-035]
errores: []
zonas_protegidas: []
---

# pantalla

Lo que sirve a los módulos de cualquier gráfica para hablar con un monitor. No toca
registros: el módulo pone tres piezas y la biblioteca hace el resto. Investigación:
[I-073](../investigacion/externa/I-073.md).

## Qué hace y qué promete

| Módulo | Qué hace | Qué pone la gráfica |
|---|---|---|
| `edid`, `tiempos`, `infoframe` | [video-edid](video-edid.md) | nada |
| `ddc` | EDID entero con reintentos; aleatorizado de HDMI 2.0 (SCDC) | `Ddc::transferir` |
| `canal_aux` | DPCD e I²C por AUX, con reintentos y esperas | `Aux::transaccion` |
| `enlace` | capacidades, qué enlaces alcanzan, entrenamiento 8b/10b, avisos | `Transmisor` |
| `panel` | brillo de un eDP por AUX, de 0 a 65535 | `Aux` |
| `dsc` | parámetros de compresión y su paquete (PPS) | programar su compresor |
| `mst` | recorrer concentradores, EDID remoto, reparto de ranuras | su tabla de ranuras y el ACT |

- Todo lo que contesta un monitor se comprueba: un dato imposible es un `Fallo`.
- El EDID dice entre qué frecuencias se mueve un monitor HDMI: `Cta::freesync` (bloque de AMD) y `HdmiForum::vrr` (HDMI 2.1).
- `dsc::{MODELO, FACTOR_DE_BORDE, DESVIO_OBJETIVO}` son públicas: el módulo que programa un compresor las escribe en él.
- `enlace::entrenar` prueba los enlaces que alcanzan y, si ninguno anda, dice cómo terminó
  cada uno y deja el transmisor apagado.
- El orden para encender un monitor por MST está al principio de `mst.rs`.

## Se toca libremente
Los textos y agregar capacidades.

## No tocar sin revisar
`dsc/tablas.rs` y `tiempos/tablas.rs`: números de la norma.

## Dónde tener más cuidado
Las esperas y los reintentos de AUX son los que hacen andar a monitores lentos.

### Lo que falta
- La Cezanne sigue con su propio AUX y su propio encendido (`dcn/v2_1`): esta parte no se ha
  probado con ningún monitor, ni compilado.
- Enlaces de 128b/132b (UHBR), repetidores en el cable (LTTPR), HDCP y HDMI 2.1 (FRL). Los de AMD, en
  [video-pantalla](video-pantalla.md), son propios de ese módulo.

## Pruebas
`edid::probar`. `canal_aux`, `enlace`, `dsc`, `mst` y `panel` no tienen.
