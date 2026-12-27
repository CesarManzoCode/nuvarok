---
id: ctl-red-alx
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/alx
depende_de: [controlador, biblioteca, ethernet-comun]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-alx

## Qué hace y qué promete
Módulo de los AR8161, AR8162, AR8171, AR8172 y Killer E2200, E2400 y E2500
(1969:1091, e091, e0a1, e0b1, 1090, 10a1, 10a0): inicio, PHY, cuatro colas de
envío y una de recepción, sumas, TSO, filtros, tramas grandes, contadores,
cuelgue, suspender, reanudar, despertar y retirada.
Fuentes de cada dato de hardware: I-080.

## Se toca libremente
Los textos del diario y los tamaños de los anillos (respetando el máximo del chip).

## No tocar sin revisar
No hay zonas protegidas.

## Dónde tener más cuidado
Todas las colas avisan por el vector 0.

## Pruebas
No hay pruebas automáticas ni se ha probado con la tarjeta: lo escrito se cotejó
solo contra las fuentes de I-080 y no se ha compilado.

## Lo que falta
- Sin descarga de VLAN.
- No se aplica el parche de enlace del AR8161 con subsistema 1969:0091 rev 0 ni el
  ajuste según el largo del cable.
- Sin RSS ni un vector MSI-X por cola.
