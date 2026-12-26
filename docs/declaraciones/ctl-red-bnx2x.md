---
id: ctl-red-bnx2x
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/bnx2x
depende_de: [controlador]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-bnx2x

## Qué hace y qué promete
Reconoce los Ethernet Broadcom de 10 y 20 Gbit (BCM57710 a 57840). Identifica el
chip, su función y puerto, lee del firmware de gestión la MAC y la configuración
del puerto, y falla al iniciar con `NoSoportado` diciendo todo eso. A las
funciones virtuales no las toca. No mueve tramas. Hardware cotejado: I-079.

Están escritas, sin quien las use todavía, la lectura del microcódigo
`bnx2x/*.fw` con el intérprete de sus órdenes (`microcodigo.rs`) y, en
`chip.rs`, los mensajes al MCP, los cerrojos de hardware y las copias DMAE.
`regs.rs` y `hsi.rs` se sacan por herramienta de las cabeceras de la fuente: no
se editan a mano.

## Se toca libremente
`main.rs`.

## No tocar sin revisar
`regs.rs` y `hsi.rs`.

## Dónde tener más cuidado
No prometer capacidades mientras no haya camino de datos. Nada de esto se probó
con hardware.

## Lo que falta
Con estas tarjetas no hay red. Por orden de dependencia:
- Descargar lo que dejó un controlador anterior y pedir carga y descarga al MCP.
- Reinicio e inicio de los bloques por fases (común, puerto, función), árbitro
  PXP, tabla de páginas internas, contextos, temporizadores y buscador.
- Memoria interna de los procesadores, bloques de estado, HC/IGU y MSI-X.
- Cola lenta, cola de sucesos y rampas: función, colas, MAC, filtros, modo de
  recepción y reparto.
- Envío y recepción: sumas, TSO, VLAN, tramas grandes.
- Enlace y PHY: XGXS, Warpcore y los PHY externos.
- Contadores, despertar, recuperación de errores, suspender, reanudar y
  desconexión.

## Pruebas
No tiene.
