---
id: hba
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/hba
depende_de: [controlador, scsi]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# hba

## Qué hace y qué promete
Lo común de los controladores cuyo firmware presenta unidades que hablan SCSI.
El módulo implementa `Adaptador` (órdenes, colas, topología, reinicio) y
`Controlador` lo convierte en un controlador entero de la familia
`almacenamiento`: reconoce unidades, traduce órdenes, vence plazos, aborta,
reinicia la unidad o el controlador, duerme y avisa de altas y bajas.
`Adaptador::simular` deja contestar el reconocimiento de lo que no habla SCSI
(volúmenes con protocolo propio, discos SATA tras un HBA).

## Se toca libremente
Textos, contadores y los ayudantes de `util.rs`.

## No tocar sin revisar
`motor.rs`: el reparto de ranuras y la regla de que una orden que entró en el
aparato no se da por terminada hasta que vuelve o se reinicia el controlador,
porque mientras tanto puede tocar su memoria.

## Dónde tener más cuidado
La ranura propia y las órdenes que vencen. Un `Err` de `mandar` significa que
no quedó nada en el aparato.

## Pruebas
No tiene pruebas propias ni se ha compilado ni probado contra el hardware. Los
datos del hardware están cotejados con las fuentes que anota I-101.

## Lo que falta
- Lo que no cubra el rasgo `Adaptador` (por ejemplo, profundidad de cola que
  cambia sola) lo resuelve cada módulo.
