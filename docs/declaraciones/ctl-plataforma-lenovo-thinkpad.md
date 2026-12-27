---
id: ctl-plataforma-lenovo-thinkpad
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/lenovo-thinkpad
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-lenovo-thinkpad

## Qué hace y qué promete
ThinkPad e IBM por `HKEY`: teclas, tapa, modo tableta, luz del teclado, umbrales de carga, perfiles DYTC, luces de silencio, radios, y ventiladores y temperaturas del controlador embebido. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Los umbrales van por `BCSG`/`BCTG` y compañía. El ventilador se manda escribiendo en el controlador embebido: qué registros son lo dice el principio de la versión de la BIOS, y el rescate lo devuelve al firmware.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Curvas propias del controlador embebido y los ventiladores de las que no tienen esos registros.
