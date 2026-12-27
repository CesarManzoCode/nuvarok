---
id: ctl-red-atlantic
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/atlantic
depende_de: [controlador, biblioteca, ethernet-comun]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-atlantic

## Qué hace y qué promete
Módulo de los Aquantia/Marvell AQtion AQC100, 107, 108, 109, 111, 112 (y sus
variantes S y D) y AQC113 a 116 (1d6a). Reinicio según generación y versión del
firmware (1.x con buzón, 2.x y 3.x, y memoria compartida en la segunda), MAC,
enlace, hasta cuatro colas con MSI-X y RSS, sumas, TSO, VLAN, filtros, tramas
grandes, contadores del chip, cuelgue, suspender, reanudar, despertar y
retirada.
Fuentes de cada dato de hardware: I-080.

## Se toca libremente
Los textos del diario y los tamaños de los anillos (respetando el máximo del chip).

## No tocar sin revisar
No hay zonas protegidas.

## Dónde tener más cuidado
El índice de los anillos lo conserva el chip: al arrancar los anillos propios se
adelantan hasta él. Los campos de registro se cambian con `campo`, que toma la
máscara y el valor desde su primer bit. La revisión B1 lee y escribe la memoria del
firmware de forma distinta a las anteriores.

## Pruebas
No hay pruebas automáticas ni se ha probado con la tarjeta: lo escrito se cotejó
solo contra las fuentes de I-080 y no se ha compilado.

## Lo que falta
- Firmware en el equipo (tarjetas sin memoria propia): contesta no soportado.
- Despertar por red con firmware 1.x: contesta no soportado.
- Las VLAN se filtran por programa, no en el chip.
- EEE apagado; sin ajustes de ASPM; sin temperatura, diagnóstico de cable ni
  lectura del módulo SFP (AQC100).
- Los errores de recepción solo cuentan lo que ve el módulo, no los contadores del
  firmware.
- Cambiar el MTU en la segunda generación pide de nuevo el enlace.
