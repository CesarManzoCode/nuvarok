---
id: usb-anfitrion
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/usb-anfitrion
depende_de: [controlador, biblioteca]
decisiones: [D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# usb-anfitrion

## Qué hace y qué promete
Lo que comparten los anfitriones USB que no son xHCI (`ctl-usb-ehci`, `ctl-usb-ohci`,
`ctl-usb-uhci`). `Anfitrion<C: Chip>` implementa entero `AnfitrionUsb`: ranuras, puntos, colas,
búferes, cancelación, sucesos, suspender y recuperar. Cada módulo pone un `Chip`.

- Todo lo que lee el controlador queda por debajo de 4 GiB; si el núcleo lo entrega arriba, falla
  con `NoSoportado` en vez de truncar.
- Al detenerse un punto por un error no se le sigue hasta `cancelar`.
- Si un controlador no suelta un punto, su memoria no se libera (`mem::forget`).
- El chip se destruye antes que su memoria: su `Drop` lo deja sin DMA.
- `periodico`: reparto de tiempo por ranura y árbol de listas de interrupción.

## Se toca libremente
Límites (`MAX_EN_COLA`, clases de `Reserva`).

## No tocar sin revisar
El contrato de `Chip` (`chip.rs`): lo cumplen los tres módulos.

## Dónde tener más cuidado
El orden de `cancelar`: `parar`, contar lo terminado, soltar lo demás en orden de cola, `vaciar`.
Los módulos cuentan con que entre soltar y `vaciar` no se toma ningún descriptor.

## Pruebas
Ninguna.

## Lo que falta
- Corrientes, L1 (LPM) y latencias: `NoSoportado` (los métodos sin cuerpo del trait).
- Fuera de `Datos::Fijados`, los datos se copian a búferes propios.
- Sin IOMMU y con más de 4 GiB de memoria, la reserva contigua del núcleo puede quedar arriba de
  4 GiB y el anfitrión falla al arrancar o al encolar: hace falta que el núcleo acepte pedirla abajo.
