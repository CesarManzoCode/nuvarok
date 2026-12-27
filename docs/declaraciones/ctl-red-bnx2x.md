---
id: ctl-red-bnx2x
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/bnx2x
depende_de: [controlador, comun-broadcom]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-bnx2x

## Qué hace y qué promete
Ethernet Broadcom de 10 y 20 Gbit: BCM57710, 57711, 57712, 57800, 57810, 57811 y
57840, funciones físicas con el puerto sin partir. Usa el microcódigo
`bnx2x/bnx2x-{e1,e1h,e2}-7.13.21.0.fw`.
- Hasta 4 pares de colas con reparto por direcciones y puertos (una sola si no
  hay MSI-X con varios vectores; sirven MSI-X, MSI e INTx), sumas, TSO (hasta
  57344 bytes), VLAN, tramas de 9600, 16 direcciones propias, grupos y modo
  promiscuo.
- Enlace: PHY internos (SerDes, XGXS y Warpcore) y externos BCM8073, 8705, 8706,
  8726, 8722/8727, 8481, 84823, 84833, 84834, 84858, 54616/54618SE y SFX7101;
  módulos SFP+ con aviso al ponerlos y quitarlos y la aprobación que exija la
  tarjeta; ahorro de energía del enlace; velocidad negociada, en parte o fija.
- Contadores del microcódigo, de la memoria de paso y del MAC.
- Averías: paridad, procesador del chip detenido, bloque con error grave o
  microcódigo que no contesta. Se suelta el chip y una sola función lo reinicia
  cuando las demás ya lo soltaron; después se vuelve a cargar. Un envío 5 s
  parado vuelve a cargar solo la función. Sin ventilador, la apaga.
- Despertar con paquete mágico si la función lo admite: arranca como lo diga la
  configuración de la tarjeta. Suspender, reanudar y desconexión.

Lo que no puede manejar falla al iniciar diciendo qué es. Hardware cotejado:
I-079.

Partes: `tarjeta.rs` (el orden de todo), `carga.rs` (trato con el firmware de
gestión), `inicio.rs` (bloques por fases), `lenta.rs` (órdenes y sucesos),
`cola.rs`, `filtros.rs`, `atenciones.rs`, `recuperar.rs`, `contadores.rs`;
`enlace.rs` y los suyos (`phy`, `xgxs`, `warpcore`, `opticos`, `cobre`,
`modulos`, `macs`, `patillas`, `ahorro`). `regs.rs` y `hsi.rs` se sacan por
herramienta de las cabeceras de la fuente: no se editan a mano.

## Se toca libremente
`main.rs`, `contadores.rs`.

## No tocar sin revisar
- `regs.rs` y `hsi.rs`.
- El orden de `cargar`, `bajar` y `averiar` en `tarjeta.rs`: el firmware de
  gestión y las otras funciones del chip cuentan con él.
- La memoria de las colas (`fijar_mtu`): si el microcódigo no confirmó la
  parada, no se devuelve, porque el chip puede seguir escribiendo en ella.

## Dónde tener más cuidado
Los números de `iro(n)`: son posiciones de una tabla del microcódigo y cambian
con su versión. Todo cerrojo de hardware tomado se suelta aunque falle lo del
medio. Un solo hilo; nunca se probó con hardware real.

## Lo que falta
- Puerto partido en varias funciones (SD, SI, AFEX, BD, UFP, NPAR 1.5) y
  funciones virtuales: `NoSoportado` al iniciar.
- PHY externos sin fuente de datos: `NoSoportado` con su tipo.
- Agregación de recepción (LRO), varias prioridades de envío, pausa por
  prioridad y DCBX, túneles, marcas de tiempo, iSCSI y FCoE: no están.
- Conservar el enlace al recargar (LFA) y los avisos de estado que pide el
  firmware de gestión: no están; a ese pedido se le contesta que no.
- La prueba de memoria interna del 57710 al arrancar y las pruebas en bucle.
- La lista de VLAN se filtra en el controlador, no en el chip.
- Despertar al aparecer el enlace: `NoSoportado`.
- Tras una avería que el reinicio no cura, la tarjeta queda fuera hasta apagar el
  equipo.

## Pruebas
No tiene.
