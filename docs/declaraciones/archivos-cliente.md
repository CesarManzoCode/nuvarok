---
id: archivos-cliente
tipo: declaracion
capa: pieza
codigo: usuario/archivos-cliente
depende_de: [comun, biblioteca]
decisiones: [D-011, D-021, D-029, D-035]
errores: [E-430, E-474]
zonas_protegidas:
  - ruta: usuario/archivos-cliente/src/protocolo.rs#formas
    huella: ""
    motivo: "La forma en bytes de las peticiones, respuestas, atributos, cambios, credenciales, montajes y estadísticas la comparten el servicio, su biblioteca cliente y cualquier programa que le hable por el canal (el servicio de usuarios, el intérprete de órdenes, la sección de pruebas de inicio). Los tamaños se comprueban al compilar; cambiar un campo, un número de operación o un código de error rompe a todos sin que el compilador lo note."
---

# archivos-cliente

El cliente del servicio de [archivos](archivos.md) y lo que viaja por sus canales
(`cliente.rs`, `protocolo.rs`, `codec.rs`, y con qué se nombra un disco en
`discos.rs`), en un paquete aparte del servicio. `aparte.rs` (2026-12-28) es el hilo
de disco de quien no puede esperar a `archivos`. Escrito el 2026-12-28, sin
compilar.

## Qué hace y qué promete
Lo que dice [archivos](archivos.md) de la biblioteca cliente y del protocolo.
`archivos` reexporta los mismos nombres en las mismas rutas.

Existe para que quien está debajo del servicio pueda hablarle: `archivos` depende
de `usb` y `usb` de [red](red.md), así que `red` no puede depender de `archivos`.
La usan `red`, [buses](buses.md) y [entrada](entrada.md).

**`Aparte`** (escrito, sin compilar ni probar): un hilo que tiene la conexión y cumple en
orden las tareas que se le dejan; `esperar` aguarda, con plazo, a que no quede ninguna.
`Anotado` lleva el fallo de una escritura hasta la contestación de quien la pidió.
Regla ([E-430](../errores/E-430.md)): un servicio del que `archivos` pueda depender
(`red`, `wifi`, los módems, Thunderbolt, `buses`, `entrada`) no llama a `archivos` desde su
hilo; lo hace por aquí o por un hilo propio, y lo que deba contestarse después de guardar
se contesta desde él.

**`versiones`** ([E-474](../errores/E-474.md); 2026-12-30, compila, sin probar en la máquina real): con qué se sabe, sin preguntar, si lo que ya se leyó
sigue igual. La general se lee antes de pedir y la de la casilla la da la respuesta, así que un cambio a la vez que la lectura la deja vieja, nunca al
revés. Cada proceso pide la memoria una vez (`Cliente::versiones`); quien no la pide no paga nada. Qué cuenta como cambio lo dice
[archivos](archivos.md).

**`cerrar`** no espera a que esté hecho (2026-12-30, compila, sin probar en la máquina real): lo que se pida después por la misma conexión se atiende
después. Si el canal está lleno, espera como antes. Soltar un `Archivo` sí espera siempre.

## Se toca libremente
Métodos nuevos del cliente.

## No tocar sin revisar
- La zona de arriba.
- Solo puede depender de `comun` y `biblioteca`: otra dependencia puede volver a
  cerrar el ciclo.

## Lo que falta
Nada propio.
