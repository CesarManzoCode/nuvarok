---
id: ctl-almacenamiento-ufs
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/ufs
depende_de: [biblioteca, controlador, scsi, disco]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-ufs

Módulo de UFS (UFSHCI 1.1 a 4.0) por PCI. Investigación: I-103.

## Qué hace y qué promete
Levanta el enlace, sube al mayor engranaje y carriles, anuncia cada unidad
lógica como disco SCSI (biblioteca `scsi`) y la partición RPMB para órdenes
crudas. MCQ con una cola, si no la lista de un timbre. WriteBooster, hibern8
(automático y a mano), sueño del aparato, salud, reinicio de unidad lógica y del
anfitrión con repetición de la orden, desenchufe y suspender/reanudar.

## Se toca libremente
Plazos, textos y la lista de identificadores.

## No tocar sin revisar
La secuencia de arranque (HCE, enlace, NOP, fDeviceInit, cambio de modo) y los desplazamientos de las UPIU.

## Dónde tener más cuidado
La RPMB no se repite tras un error: una escritura autenticada no es idempotente. El protocolo RPMB (tramas y MAC) lo pone quien la use.

### Lo que falta
- ACPI (`QCOM24A5`): `AparatoAcpi` no da un dominio DMA; el módulo contesta que
  falta. Además el servicio `disco` no entrega aparatos ACPI, y los Qualcomm
  pueden pedir iniciar su PHY, que no está escrito.
- Una orden a la vez, sin interrupciones (se sondea) y una sola cola MCQ.
- MCQ fuera de Intel toma los desplazamientos de sus registros `DAO`, como hace
  la emulación; otro fabricante puede necesitar los suyos.
- Sin Advanced RPMB, sin cifrado en línea, sin operaciones de fondo urgentes ni
  redimensionado de WriteBooster; sin crear unidades lógicas (descriptor de
  configuración).

## Pruebas
Ninguna todavía. Sin compilar ni probar en hardware (2026-12-26).
