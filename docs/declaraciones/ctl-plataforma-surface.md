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
Surface por el SAM sobre puerto serie: baterías (también la de la base de la Book 3), corriente, perfil, temperaturas, giro, modo tableta por la postura o la funda y desacople de la base de las Book. Publica en el bus `sam-hid` el teclado y el panel táctil que van por el SAM (y el teclado de las Laptop 1 y 2), que interpreta [hid-sam](ctl-entrada-hid-sam.md). Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Cada trama con secuencia se acusa; las órdenes tienen plazo y tres intentos.
El desacople pedido (por el botón o por la orden) se confirma solo, sin que nadie desmonte antes lo que la base tenga puesto (USB, tarjeta): puede perderse lo que no se haya escrito.
Soltar la base es una acción: no se repite al despertar.
Qué aparatos HID hay se averigua preguntando a cada lugar; uno que no está cuesta medio segundo al arrancar.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- El portalápiz, los sensores y la línea de despertar no se han probado en un equipo. No se vacía la cola de sucesos retenidos del SAM al despertar (la orden de «devolver» de la línea).
- La línea de despertar del SAM no se arma.
- Si el SAM pierde el hilo, no hay reinicio del puerto más allá de vaciarlo al reanudar.
- El portalápiz, los sensores y los demás aparatos HID del SAM que no son teclado ni panel no se publican.
- No se puede bloquear el desacople.
