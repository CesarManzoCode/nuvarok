---
id: ctl-red-bnx2
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/bnx2
depende_de: [controlador, comun-broadcom]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-bnx2

## Qué hace y qué promete
Broadcom NetXtreme II de 1 Gbit: BCM5706, 5708, 5709 y 5716, cobre y SerDes.
Carga los microcódigos `bnx2/*`, comprobando cada tramo contra el archivo; habla
con el firmware de arranque; MSI-X (hasta 4 colas de recepción en 5709/5716
revisión B en adelante), MSI o línea; sumas, TSO, VLAN, filtros, tramas de 9000
(no en 5709 revisión A), contadores del bloque de estadísticas, control de flujo,
despertar con paquete mágico (no en 5708), reinicio tras 5 s de envío colgado,
suspender, reanudar y desconexión. Hardware cotejado: I-079.

## Se toca libremente
`main.rs`.

## No tocar sin revisar
`carga.rs` y el arranque en `bnx2.rs`: el orden de microcódigo, contextos y
saludo al firmware es el que el chip exige.

## Dónde tener más cuidado
Un solo hilo; nunca se probó con hardware real.

## Lo que falta
- 5706 A0, y 5706 A1 fuera de PCI-X: el módulo contesta `NoSoportado`.
- 5706S: detección paralela y sus temporizadores de SerDes; el enlace puede no
  subir contra un interlocutor que no negocia.
- Fijar 2,5 Gbit/s en SerDes: `NoSoportado`.
- PHY remoto de servidores de cuchillas: solo se avisa en el diario.
- NVRAM, bit de PCI-X a 133 MHz, rodeo de MSI del puente AMD-8132, varias colas
  de envío, moderación de interrupciones, despertar por enlace y espera del
  firmware de gestión al arrancar: no están.

## Pruebas
No tiene.
