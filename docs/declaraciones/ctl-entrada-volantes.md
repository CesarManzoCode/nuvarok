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
- Logitech clásicos (MOMO, DFP, DFGT, G25, G27, G29, G923 de PlayStation): pasan a su modo
  propio; fuerza constante, rampas y periódicos sumados aquí; resorte y amortiguador en la base,
  y fricción donde la tienen; luces de G27, G29 y del `c266`.
- Logitech G920 y G923 de Xbox: fuerza por HID++ (`0x8123`), con resorte, amortiguador,
  inercia y fricción.
- Fanatec: lo mismo, con resorte, amortiguador, inercia y fricción en la base.
- Thrustmaster T300RS (también su modo avanzado), T248, TX, TS-XW, T150 y TMX: cambio de modo,
  fuerza sumada aquí y condiciones en la base.
- El giro se ajusta (`Ajuste::Giro`), dentro de lo que admite cada modelo.

## Se toca libremente
El paso de la mezcla y los grados de giro.

## No tocar sin revisar
Las órdenes de fuerza: un byte equivocado mueve el volante con toda su fuerza.

## Dónde tener más cuidado
Al soltar o suspender hay que parar la fuerza.

## Lo que falta
- Fuerza del T500RS: no hay fuente de su protocolo; su entrada la lee el HID genérico.
- El TMX que se presenta como `b65d` no se cambia de modo: no está su código de modelo.
- Inercia y fricción en los HID++ de firmware antiguo y fricción en los Logitech que no la tienen.
- La lectura de T248, TX y TS-XW usa su descriptor tal cual, sin confirmar que lo declaren bien.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
