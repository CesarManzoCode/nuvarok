---
id: ctl-red-atl1c
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/atl1c
depende_de: [controlador, biblioteca, ethernet-comun]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-atl1c

## Qué hace y qué promete
Módulo de los AR8131, AR8132, AR8151 y AR8152 (1969:1063, 1062, 1073, 1083,
2060, 2062): inicio, PHY, anillos, sumas de envío, TSO, VLAN, filtros, tramas
grandes, contadores, cuelgue, suspender, reanudar, despertar y retirada.
Fuentes de cada dato de hardware: I-080.

## Se toca libremente
Los textos del diario y los tamaños de los anillos (respetando el máximo del chip).

## No tocar sin revisar
No hay zonas protegidas.

## Dónde tener más cuidado
El PHY se alcanza por MDIO a través del MAC; los ajustes dependen del modelo.

## Pruebas
No hay pruebas automáticas ni se ha probado con la tarjeta: lo escrito se cotejó
solo contra las fuentes de I-080 y no se ha compilado.

## Lo que falta
- No se aplican los ajustes del fabricante por el puerto de depuración del PHY.
- Las direcciones unicast extra se atienden pasando a promiscuo.
- Una sola cola; la suma de recepción no se informa; EEE apagado.
