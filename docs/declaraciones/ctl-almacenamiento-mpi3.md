---
id: ctl-almacenamiento-mpi3
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/mpi3
depende_de: [controlador, biblioteca, scsi, lsi]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/almacenamiento/mpi3/src/chip.rs#iniciar
    huella: ""
    motivo: "Orden de puesta en marcha: IOC apagado, colas de administración, encendido, hechos, búferes libres, IOC INIT, sucesos, colas de operación y puerto."
  - ruta: usuario/controladores/almacenamiento/mpi3/src/chip.rs#Respuestas
    huella: ""
    motivo: "Bit de fase de las colas de respuesta: un descriptor viejo tomado por nuevo termina una orden que el disco no terminó."
---

# ctl-almacenamiento-mpi3

Módulo de las controladoras con MPI 3.0: serie 9600 (SAS4116), SAS5116, 5248 y 5204. Lo
común es de [lsi](lsi.md). Investigación: [I-100](../investigacion/externa/I-100.md).

## Qué hace y qué promete
- Registros del sistema, reinicio de mensajes y suave, colas de administración y un par
  de colas de operación, listas de tramos con una cadena por orden.
- Discos SAS y SATA, NVMe y volúmenes RAID, por las páginas de aparato; los expansores
  los recorre el firmware.
- Sucesos con acuse; un aparato que se va recibe reinicio de destino y se quita.
- Abortar, reiniciar unidad y destino; código de falla; apagado avisado al firmware al
  suspender; reanudar desde cero.

## Se toca libremente
Textos, plazos, el número de órdenes y los identificadores PCI (con su fuente).

## No tocar sin revisar
Las dos zonas protegidas.

## Dónde tener más cuidado
El tamaño de las entradas de las colas de operación lo dice el registro de configuración,
no los hechos del firmware.

## Pruebas
Sin compilar ni probar (2026-12-26).

### Lo que falta
- Un solo par de colas de operación y un vector, sin moderación de interrupciones.
- No se le repite la hora al firmware después de iniciarlo.
- Sin registro persistente de sucesos ni volcado de diagnóstico: solo el código de falla.
- Estrangulado de volúmenes y vía rápida: toda orden va por el firmware.
- CDB de más de 32 bytes: `NoSoportado`.
- Un apagado o un disco oculto solo se han escrito según la especificación; no se han
  visto en una controladora.
