---
id: ctl-red-atl1
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/atl1
depende_de: [controlador, biblioteca, ethernet-comun]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-atl1

## Qué hace y qué promete
Módulo de los Attansic/Atheros L1 (1969:1048), L2 (1969:2048) y L1E (1969:1026,
con sus variantes L2eA y L2eB): inicio, PHY y enlace, envío y recepción, filtros,
tramas grandes donde el chip las admite, contadores, detección de cuelgue,
suspender y reanudar, despertar por red y retirada en caliente.
Fuentes de cada dato de hardware: I-080.

## Se toca libremente
Los textos del diario y los tamaños de los anillos (respetando el máximo del chip).

## No tocar sin revisar
No hay zonas protegidas.

## Dónde tener más cuidado
Los tres chips no comparten formato de anillos. El L1E recibe por páginas
numeradas en secuencia: perder la secuencia levanta el aviso manual, que reinicia
la tarjeta.

## Pruebas
No hay pruebas automáticas ni se ha probado con la tarjeta: lo escrito se cotejó
solo contra las fuentes de I-080 y no se ha compilado.

## Lo que falta
- La MAC no se lee de la memoria flash ni de la EEPROM: se usa la que quedó en el
  registro y, si no es válida, una al azar que se avisa.
- L1 rev 0x8001 y 0x9001 a 0x9003: no se hace el control de flujo antiguo.
- L2: MTU 1500, sin sumas ni TSO (se contesta no soportado).
- L1 y L1E: TSO solo IPv4 (IPv6 contesta no soportado).
- Una sola cola; los contadores del L2 se muestran sin interpretar.
