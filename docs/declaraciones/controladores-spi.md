---
id: controladores-spi
tipo: declaracion
capa: pieza
codigo: [usuario/controladores/buses/spi-intel, usuario/controladores/buses/spi-intel-flash, usuario/controladores/buses/spi-amd, usuario/controladores/buses/spi-dw]
depende_de: [controlador, biblioteca, paquete-controladores]
decisiones: [D-011, D-029, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/buses/spi-intel-flash/src/main.rs#ciclo
    huella: ""
    motivo: "Solo pide ciclos de lectura sobre la flash del firmware."
  - ruta: usuario/controladores/buses/spi-amd/src/main.rs#transferir
    huella: ""
    motivo: "Niega habilitar la escritura donde hay una flash."
---

# controladores-spi

## Qué hace y qué promete
`BusSpi` por sondeo.
- `spi-intel`: SSP de Intel LPSS por PCI y por ACPI (Bay Trail a Broadwell), palabras de 4 a 32 bits.
- `spi-intel-flash`: la flash del firmware tras el PCH, **solo lectura**: órdenes `9F`, `05`, `03`, `0B`, `13`, `0C`; lo demás, `Rechazado`.
- `spi-amd`: `AMDI0061/0062/0063`; manda y después lee, hasta 70 bytes. Donde contesta una flash (o no se puede saber) niega `06` y `50`.
- `spi-dw`: DesignWare SSI del PSE de Elkhart Lake; una transacción no pasa de la FIFO.

## Se toca libremente
Textos y diario.

## No tocar sin revisar
Las dos zonas protegidas: una escritura en la flash del firmware puede dejar la placa sin arrancar.

## Dónde tener más cuidado
`spi-amd` habla con los registros del bus donde suele estar el firmware.

## Lo que falta
- Sin DMA ni interrupción; sin modos dobles o cuádruples (el trait no los tiene).
- LPSS y SSI: sin primero el bit bajo ni selección en alto (`NoSoportado`).
- La flash de los chipsets anteriores a Broxton (tras el LPC) no tiene módulo.
- `spi-amd`: sin el modo de anillo por DMA de `AMDI0063`.

## Pruebas
Sin ejecutar ni compilar todavía (2026-12-25): no hay pruebas automáticas ni se ha probado en ninguna máquina. Fuentes y datos: I-066.
