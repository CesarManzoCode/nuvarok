---
id: ctl-red-iavf
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/iavf
depende_de: [controlador, intel-ethernet]
decisiones: [D-011, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-iavf

## Qué hace y qué promete
Funciones virtuales de las series 700 y 800 (virtchnl 1.1): colas, interrupciones, MAC, grupos, VLAN, promiscuo si la
función física confía, RSS, sumas, TSO, tramas grandes, avisos de enlace y de reinicio, contadores que da la física.

## Se toca libremente
Máximo de filtros (64 grupos, 64 VLAN).

## No tocar sin revisar
Ninguna zona marcada todavía.

## Dónde tener más cuidado
El largo exacto de cada mensaje: la función física rechaza los que no cuadran.

## Pruebas
Ninguna: no se ha compilado ni probado en un chip. Los datos de hardware están cotejados según I-077.

## Lo que falta
- Elegir velocidad: la gobierna la función física.
- VLAN versión 2 y descriptores flexibles: no se piden.
- Más de 4 pares de colas: no se usan.
