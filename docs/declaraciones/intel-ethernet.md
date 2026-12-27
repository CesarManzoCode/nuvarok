---
id: intel-ethernet
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/intel-ethernet
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-035]
errores: []
zonas_protegidas: []
---

# intel-ethernet

## Qué hace y qué promete
Lo común de los módulos de Ethernet Intel: la familia `red` entera (`tarjeta::Tarjeta<C: Chip>`), los anillos de tramas,
los formatos de descriptor (avanzado, 16 y 32 bytes de la serie 700, flexible de la 800), la cola de administración,
contadores que dan la vuelta y MAC. Cada módulo pone solo su `Chip`. Reinicio por niveles (colas, función, global) si una
cola de envío pasa 5 s sin avanzar o el chip avisa; dormir y despertar vuelven a programarlo todo; el aparato ausente se
nota por registros en unos y se declara.

## Se toca libremente
Plazos, número de descriptores, pares de colas como mucho (4).

## No tocar sin revisar
Ninguna zona marcada todavía.

## Dónde tener más cuidado
`colas.rs`: el chip escribe en los anillos; los largos que dice se validan contra el búfer y la trama máxima.

## Pruebas
Ninguna: no se ha compilado ni probado en un chip. Los datos de hardware están cotejados según I-077.

## Lo que falta
- Ahorro de energía del chip: no se configura. El control de flujo es de cada módulo, no de esta pieza.
- VXLAN/GENEVE y sumas de encapsulados: la familia no las pide.
