---
id: ctl-red-sky2
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/sky2
depende_de: [controlador, biblioteca, ethernet-comun]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-sky2

## Qué hace y qué promete
Módulo de los Marvell Yukon-2 (familia 88E80xx) y las SysKonnect y D-Link que los
llevan: XL, EC, EC Ultra, Extreme, FE, FE+, Supreme, Ultra 2 y Optima. Inicio por
modelo, PHY, listas de envío, recepción y estado, sumas de envío, suma de recepción
en los chips que la marcan, TSO IPv4, VLAN, filtros, tramas grandes, contadores,
cuelgue, reinicio ante errores de hardware, suspender, reanudar, despertar y
retirada.
Fuentes de cada dato de hardware: I-080.

## Se toca libremente
Los textos del diario y los tamaños de los anillos (respetando el máximo del chip).

## No tocar sin revisar
No hay zonas protegidas.

## Dónde tener más cuidado
Los anchos de escritura de cada registro y el orden del encendido dependen del
modelo (chip.rs). Todas las direcciones van por debajo de 4 GiB. La lista de estado
es la única que avisa de envíos terminados y tramas recibidas.

## Pruebas
No hay pruebas automáticas ni se ha probado con la tarjeta: lo escrito se cotejó
solo contra las fuentes de I-080 y no se ha compilado.

## Lo que falta
- En las tarjetas de dos puertos solo se maneja el primero (se avisa).
- El EC de revisión A1 y los modelos desconocidos contestan no soportado.
- No están los ajustes extra de PCIe de los Optima tras el reinicio (PSM y PEX), ni
  el vigía del FIFO de recepción colgado de los chips con memoria.
- Suma de recepción en los chips antiguos, TSO IPv6 (contesta no soportado), RSS,
  moderación ajustable y colas múltiples.
- Las direcciones unicast extra se atienden pasando a promiscuo.
