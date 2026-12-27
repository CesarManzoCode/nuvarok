---
id: usb-almacen
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/usb-almacen
depende_de: [controlador, scsi, ata, biblioteca]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# usb-almacen

## Qué hace y qué promete
Lo común del almacenamiento USB: el trait `Transporte` (cómo viaja una orden
SCSI), Bulk-Only, `Almacen` (el `ControladorAlmacenamiento` sobre cualquier
transporte, una unidad por unidad lógica), las órdenes ATA a través de puentes
(SAT, JMicron, Sunplus, Cypress, Prolific) con las que se lee SMART, la tabla
de rarezas, y qué aparatos hay que cambiar de modo o preparar (`modo`,
`modo_tabla`; `modo::es_propio` la usa también el servicio `usb` para dejárselos). Vigila el cambio de medio, vacía la caché al suspender y da por
ausente lo desenchufado. Fuentes: I-104.

## Se toca libremente
Textos, plazos y filas nuevas de rarezas con su fuente.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
`puentes.rs`: una orden ATA mal armada se manda a un disco real. Las rarezas
salen de las listas citadas en I-104: no se agregan de memoria.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con un aparato.

## Lo que falta
- El ahorro de energía solo admite dormir la unidad; elegir otro nivel contesta
  «no está soportado».
- No hay DMA propio (`dma` da `None`): los datos pasan por el servicio `usb`.
- Al reanudar no se retoma lo que estaba en vuelo.
