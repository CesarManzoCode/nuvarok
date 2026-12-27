---
id: ctl-entrada-nintendo
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/nintendo
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-nintendo

Módulo de la familia `entrada` ([entrada](entrada.md)) sobre [hid](hid.md). Investigación:
[I-121](../investigacion/externa/I-121.md).

## Qué hace y qué promete
- Switch Pro y Joy-Con (USB, soporte de carga y Bluetooth): preparación paso a paso, calibración de
  palancas del mando, botones, movimiento, batería, luces de jugador y vibración.
- Adaptador de GameCube: cuatro puestos que aparecen y se van, con vibración si hay corriente.
- Wii Remote (con Nunchuk o Classic Controller) y Wii U Pro, por Bluetooth: botones, palancas,
  aceleración, batería, luces y motor.

## Se toca libremente
Textos y zonas muertas.

## No tocar sin revisar
El orden de preparación de Switch y el de la extensión del Wii Remote.

## Dónde tener más cuidado
Las respuestas llegan sueltas: cada paso tiene su plazo y sus reintentos.

## Lo que falta
- Los dos Joy-Con son dos aparatos: no se juntan en un mando.
- Vibración con frecuencias fijas; sin NFC, cámara infrarroja ni calibración del movimiento.
- Las palancas de Classic y Wii U Pro usan centros y recorridos nominales.
- Balance Board, batería de Wii y Motion Plus.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
