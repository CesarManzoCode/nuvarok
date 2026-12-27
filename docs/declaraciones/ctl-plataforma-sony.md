---
id: ctl-plataforma-sony
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/sony
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-sony

## Qué hace y qué promete
VAIO por `SNY5001`: teclas, cuidado de la batería (50, 80 o 100), perfil térmico, luz del teclado, radios, panel táctil y encender al abrir la tapa. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
La luz del teclado solo se escribe.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Conmutador de gráfica y giro del ventilador: no se ofrecen.
- Las anteriores van por [sony-spic](ctl-plataforma-sony-spic.md).
