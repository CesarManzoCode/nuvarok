---
id: ctl-entrada-steam
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/steam
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-steam

Módulo de la familia `entrada` ([entrada](entrada.md)) sobre [hid](hid.md). Investigación:
[I-121](../investigacion/externa/I-121.md).

## Qué hace y qué promete
Steam Controller (cable y receptor) y controles del Steam Deck: apaga el modo que emula teclado y
ratón y da el mando entero, con movimiento y batería; el panel derecho sale además como ratón
(segundo aparato). Vibración: motores en el Deck, pulsos en los paneles del Steam Controller. Al
soltar el aparato le devuelve sus ajustes de fábrica.

## Se toca libremente
Sensibilidad del panel como ratón y textos.

## No tocar sin revisar
La repetición del apagado del modo emulado: sin ella el mando puede volver a él.

## Dónde tener más cuidado
El panel izquierdo y la palanca comparten sitio en el informe del Steam Controller.

## Lo que falta
- El panel izquierdo como aparato propio y la presión de los paneles.
- El Steam Controller por Bluetooth.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
