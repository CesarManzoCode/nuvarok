---
id: archivos-cliente
tipo: declaracion
capa: pieza
codigo: usuario/archivos-cliente
depende_de: [comun, biblioteca]
decisiones: [D-011, D-021, D-029, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/archivos-cliente/src/protocolo.rs#formas
    huella: ""
    motivo: "La forma en bytes de las peticiones, respuestas, atributos, cambios, credenciales, montajes y estadísticas la comparten el servicio, su biblioteca cliente y cualquier programa que le hable por el canal (el servicio de usuarios, el intérprete de órdenes, la sección de pruebas de inicio). Los tamaños se comprueban al compilar; cambiar un campo, un número de operación o un código de error rompe a todos sin que el compilador lo note."
---

# archivos-cliente

El cliente del servicio de [archivos](archivos.md) y lo que viaja por sus canales
(`cliente.rs`, `protocolo.rs`, `codec.rs`, y con qué se nombra un disco en
`discos.rs`), en un paquete aparte del servicio. Escrito el 2026-12-28, sin
compilar.

## Qué hace y qué promete
Lo que dice [archivos](archivos.md) de la biblioteca cliente y del protocolo.
`archivos` reexporta los mismos nombres en las mismas rutas.

Existe para que quien está debajo del servicio pueda hablarle: `archivos` depende
de `usb` y `usb` de [red](red.md), así que `red` no puede depender de `archivos`.
La usan `red`, [buses](buses.md) y [entrada](entrada.md).

## Se toca libremente
Métodos nuevos del cliente.

## No tocar sin revisar
- La zona de arriba.
- Solo puede depender de `comun` y `biblioteca`: otra dependencia puede volver a
  cerrar el ciclo.

## Lo que falta
Nada propio.
