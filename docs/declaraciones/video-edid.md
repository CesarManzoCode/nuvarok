---
id: video-edid
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/pantalla/src/edid.rs, usuario/controladores-comun/pantalla/src/edid/, usuario/controladores-comun/pantalla/src/tiempos.rs, usuario/controladores-comun/pantalla/src/tiempos/, usuario/controladores-comun/pantalla/src/infoframe.rs
depende_de: [controlador]
decisiones: [D-011, D-017, D-029, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores-comun/pantalla/src/tiempos/tablas.rs
    huella: ""
    motivo: "Tablas normalizadas DMT y VIC: un número cambiado deja un monitor sin imagen sin que nada falle a la vista."
---

# video-edid

Datos del monitor, parte de la biblioteca [pantalla](pantalla.md): EDID, tiempos y paquetes de
información. Es cálculo puro: no toca ningún aparato. Investigación: [I-050](../investigacion/externa/I-050.md).

## Qué hace y qué promete

- `edid::Edid::leer(bytes)`: bloque base 1.3 y 1.4, extensiones CTA-861 y
  DisplayID 1.x y 2.0. Solo falla con menos de 128 bytes o si no es un EDID; lo
  dañado o truncado se aprovecha y queda dicho en `problemas()`
  ([D-035](../decisiones/D-035.md)). Ningún contenido provoca pánico.
- `modos()` (RGB, el preferido primero, sin repetidos), `modos_420()`,
  `preferido()`, `audio()`, `es_hdmi()`, `reloj_tmds_maximo_khz()`,
  `rango_completo_elegible()`, `nombre()`; los campos públicos traen lo demás
  (colorimetría, HDR, HDMI Forum, rangos, cromaticidad).
- `edid::bloques(leidos)`: cuántos bloques hay que pedirle al monitor.
- `edid::eld(audio, hdmi)` (también `infoframe::eld`): el ELD versión 2.
- `tiempos`: `dmt()`, `dmt_por_id`, `dmt_buscar`, `cea(vic)`, `forma_cea`,
  `cvt(ancho, alto, milihertz, reducido)`, `cvt_reducido_2`, `gtf`,
  `gtf_con_curva`. Con datos imposibles las fórmulas devuelven un modo en cero.
  En un modo entrelazado los campos verticales son del cuadro completo.
- `infoframe`: `avi(modo, edid)`, `vendor_hdmi(modo)`, `audio(canales, ca)`,
  `spd(fabricante, producto)`, `vic_hdmi(modo)`; `avi_con` (codificación y
  colorimetría elegidas), `hdr`, y `hdr_dp` y `audio_dp` para DisplayPort. Cada paquete son 32 bytes:
  tipo, versión, largo, suma y datos desde el byte 4.

## Se toca libremente
La interpretación de bloques nuevos y los textos de los problemas.

## No tocar sin revisar
- `tiempos/tablas.rs`: tablas normalizadas; un número mal deja sin imagen.

## Dónde tener más cuidado
Todo lo que entra viene de fuera: cada acceso comprueba que el byte exista.

## Pruebas
`edid::probar()`, que llama la sección de video de `inicio`: el EDID del monitor
de la máquina (nombre, HDMI, preferido, modos, audio, ELD y AVI), los valores de
control de CVT y GTF, todos sus recortes, la suma dañada, 600 copias con bytes
alterados y una extensión DisplayID armada.
