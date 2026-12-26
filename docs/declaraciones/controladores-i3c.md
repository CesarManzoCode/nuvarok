---
id: controladores-i3c
tipo: declaracion
capa: pieza
codigo: [usuario/controladores/buses/i3c-hci, usuario/controladores/buses/i3c-dw, usuario/controladores-comun/buses/src/i3c.rs, usuario/controlador/src/buses/i3c.rs]
depende_de: [controlador, biblioteca, paquete-controladores]
decisiones: [D-011, D-029, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores-comun/buses/src/i3c.rs#transferir
    huella: ""
    motivo: "Decide si una dirección se habla en I3C o en I²C."
---

# controladores-i3c

## Qué hace y qué promete
I3C ofrecido como `BusI2c`. Al arrancar: `RSTDAA`, `DISEC` y `ENTDAA`; una dirección repartida (desde 0x09) se habla en SDR y cualquier otra como aparato I²C del mismo bus.
- Lo que I²C no tiene va por `buses::i3c` (`BusI2c::como_i3c`): aparatos repartidos, HDR-DDR (solo HCI que lo declare) e interrupciones en banda, que necesitan la interrupción del controlador y llegan como aviso.
- `i3c-hci`: MIPI I3C HCI 1.0 a 2.0 (órdenes v1, PIO): Intel por PCI, `1022:444c` y `AMDI5017`.
- `i3c-dw`: DesignWare (`AMDI0015`).

## Se toca libremente
Textos y diario.

## No tocar sin revisar
El reparto de direcciones.

## Dónde tener más cuidado
No se sabe qué direcciones I²C fijas hay en el bus antes de repartir: una podría coincidir con una dinámica.

## Lo que falta
- Conexión en caliente y cambio de maestro: se rechazan.
- HDR-DDR en DesignWare: `NoSoportado`.
- Un tramo no pasa de la FIFO (se carga antes de las órdenes); sin DMA. Órdenes v2 del HCI: `NoSoportado`.
- En `AMDI5017` no se programan sus tiempos `OD/PP` ni su umbral de respuestas propios.
- DesignWare: no se leen PID, BCR ni DCR.

## Pruebas
Sin ejecutar ni compilar todavía (2026-12-25): no hay pruebas automáticas ni se ha probado en ninguna máquina. Fuentes y datos: I-066.
