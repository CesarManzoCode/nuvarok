---
id: ctl-plataforma-surface
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/surface
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-surface

## Qué hace y qué promete
Surface por el SAM sobre puerto serie: baterías, corriente, perfil, temperaturas, giro y la funda en modo tableta. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Cada trama con secuencia se acusa; las órdenes tienen plazo y tres intentos.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Teclado y panel táctil que van por el SAM, desacople de la Book 2 y 3, modo tableta por postura (POS) y avisos de la batería de la base de la Book 3 (otro registro de sucesos): no se hacen.
- La línea de despertar del SAM no se arma.
- Si el SAM pierde el hilo, no hay reinicio del puerto más allá de vaciarlo al reanudar.
