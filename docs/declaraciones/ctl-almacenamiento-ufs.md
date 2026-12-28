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

Módulo de UFS (UFSHCI 1.1 a 4.0) por PCI o anunciado por ACPI. Investigación: I-103, I-129.

## Qué hace y qué promete
Levanta el enlace, sube al mayor engranaje y carriles, anuncia cada unidad
lógica como disco SCSI (biblioteca `scsi`) y la partición RPMB para órdenes
crudas. MCQ con una cola, si no la lista de un timbre. WriteBooster, hibern8
(automático y a mano), sueño del aparato, salud, reinicio de unidad lógica y del
anfitrión con repetición de la orden, desenchufe y suspender/reanudar.

**Por ACPI** (2026-12-28, `QCOM24A5`): registros del primer recurso de memoria, DMA por el dominio que el
núcleo le pone al aparato, `_PS0`/`_PS3` al reanudar y al suspender. Se elige el UniPro propio, se conservan los
ciclos por microsegundo y el arranque del enlace que puso el firmware y se usan las colas MCQ de Qualcomm.

## Se toca libremente
Plazos, textos y la lista de identificadores.

## No tocar sin revisar
La secuencia de arranque (HCE, enlace, NOP, fDeviceInit, cambio de modo) y los desplazamientos de las UPIU.

## Dónde tener más cuidado
La RPMB no se repite tras un error: una escritura autenticada no es idempotente. El protocolo RPMB (tramas y MAC) lo pone quien la use.

### Lo que falta
- ACPI (`QCOM24A5`): los relojes y el PHY son los que dejó el firmware (el ACPI no los describe). Solo lo hay en
  equipos ARM, donde Nuvarok todavía no arranca.
- Una orden a la vez, sin interrupciones (se sondea) y una sola cola MCQ.
- MCQ fuera de Intel y Qualcomm toma los desplazamientos de sus registros `DAO`, como hace
  la emulación; otro fabricante puede necesitar los suyos.
- Sin Advanced RPMB, sin cifrado en línea, sin operaciones de fondo urgentes ni
  redimensionado de WriteBooster; sin crear unidades lógicas (descriptor de
  configuración).

## Pruebas
Ninguna todavía. Sin compilar ni probar en hardware (2026-12-26).
