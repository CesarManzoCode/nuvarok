---
id: ctl-entrada-volantes
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/volantes
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-volantes

Módulo de la familia `entrada` ([entrada](entrada.md)) sobre [hid](hid.md). Investigación:
[I-121](../investigacion/externa/I-121.md).

## Qué hace y qué promete
- Logitech (MOMO, DFP, DFGT, G25, G27, G29): los que se anuncian como volante corriente pasan a su
  modo propio; giro de 900 grados; fuerza constante, rampas y periódicos sumados aquí; luces de
  G27 y G29.
- Fanatec: lo mismo, y resorte, amortiguador, inercia y fricción en la base.
- Thrustmaster T300RS, T248, TX y TS-XW: cambio de modo, giro y fuerza sumada aquí. El informe del
  T300RS se lee a mano.

## Se toca libremente
El paso de la mezcla y los grados de giro.

## No tocar sin revisar
Las órdenes de fuerza: un byte equivocado mueve el volante con toda su fuerza.

## Dónde tener más cuidado
Al soltar o suspender hay que parar la fuerza.

## Lo que falta
- G920 y G923 (fuerza por HID++), T150, TMX, T500RS y el modo avanzado del T300RS.
- Resorte y amortiguador en Logitech y Thrustmaster; el centrado de fábrica queda quitado.
- El giro no se puede ajustar: `Ajuste` no tiene esa operación.
- La lectura de T248, TX y TS-XW usa su descriptor tal cual, sin confirmar que lo declaren bien.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
